/* The few FFmpeg calls that decoding needs, behind a small interface for Rust.
 *
 * The frames come from the network, so any of them can be damaged. After every error the FFmpeg
 * decoder is thrown away, because damage can leave it a picture behind for good. The next call
 * starts a new one. H.264 has no checksum, so a few kinds of damage still look like good video.
 *
 * On graphics hardware, FFmpeg reads only the headers itself, and the driver does not say when the
 * rest is damaged. The picture is copied back to memory, so it is used like any other.
 */

#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <string.h>
#if defined(__SSE2__) || defined(_M_X64)
#include <emmintrin.h>
#define FAST_SPLIT /* several pixels at once, which every x64 processor can do */
#endif

/* Coded sizes are multiples of 16, so 1080 rows are coded as 1088. */
enum { MAX_WIDTH = 1920, MAX_HEIGHT = 1080, MAX_CODED_HEIGHT = 1088 };

/* These match `explain` in mod.rs. */
enum { DECODED, DAMAGED, TOO_LARGE, WRONG_FORMAT, NO_PICTURE, NOT_STARTED, REORDERED, HARDWARE };

struct wr_decoder {
    AVCodecContext *context; /* NULL until the next frame starts it */
    AVPacket *packet;
    AVFrame *frame;
    AVBufferRef *device; /* the graphics hardware, or NULL to decode on the processor */
    enum AVPixelFormat format; /* what the decoder gives */
    AVFrame *copy; /* the hardware's picture in memory, as NV12 */
    int refusal; /* why choose_format refused, or DECODED */
    int buffers; /* pictures that FFmpeg asked for during this call */
    uint8_t finished[MAX_CODED_HEIGHT]; /* 1 for each row of pixels that was decoded */
    uint8_t colors[2][MAX_WIDTH / 2 * MAX_HEIGHT / 2]; /* the planes of `copy` that NV12 mixes */
};

struct wr_picture {
    const uint8_t *planes[3];
    int width, height, strides[3];
};

/* FFmpeg calls this for every new size or format, before it allocates anything for it. */
static enum AVPixelFormat choose_format(AVCodecContext *context, const enum AVPixelFormat *formats) {
    struct wr_decoder *decoder = context->opaque;
    if (context->coded_width > MAX_WIDTH || context->coded_height > MAX_CODED_HEIGHT ||
        context->height > MAX_HEIGHT) {
        decoder->refusal = TOO_LARGE;
        return AV_PIX_FMT_NONE;
    }
    for (; *formats != AV_PIX_FMT_NONE; formats++)
        if (*formats == decoder->format)
            return *formats;
    /* FFmpeg leaves the hardware's format out if the hardware cannot decode this video. */
    decoder->refusal = decoder->device ? HARDWARE : WRONG_FORMAT;
    return AV_PIX_FMT_NONE;
}

/* A frame needs one picture. FFmpeg asks for more to make up for frames that are missing, up to
 * 65,535 of them, and does not say that the result is wrong. */
static int one_buffer(AVCodecContext *context, AVFrame *frame, int flags) {
    struct wr_decoder *decoder = context->opaque;
    if (decoder->buffers++ > 0)
        return AVERROR_INVALIDDATA;
    return avcodec_default_get_buffer2(context, frame, flags);
}

/* With slice threads FFmpeg does not report slices that are missing or damaged, so this notes the
 * rows that were finished. Threads call it at the same time, but never for the same rows. */
static void rows_finished(AVCodecContext *context, const AVFrame *frame,
                          int offset[AV_NUM_DATA_POINTERS], int y, int type, int height) {
    struct wr_decoder *decoder = context->opaque;
    (void)frame, (void)offset, (void)type;
    if (y >= 0 && height > 0 && height <= MAX_CODED_HEIGHT - y)
        memset(decoder->finished + y, 1, height);
}

static int start(struct wr_decoder *decoder) {
    const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_H264);
    AVCodecContext *context = codec ? avcodec_alloc_context3(codec) : NULL;
    if (!context)
        return 0;
    decoder->context = context;
    if (decoder->device && !(context->hw_device_ctx = av_buffer_ref(decoder->device)))
        return 0;
    context->opaque = decoder;
    context->get_format = choose_format;
    context->get_buffer2 = one_buffer;
    context->draw_horiz_band = rows_finished;
    context->flags |= AV_CODEC_FLAG_LOW_DELAY;
    context->thread_type = FF_THREAD_SLICE; /* frame threads would add a frame of delay each */
    context->thread_count = decoder->device ? 1 : 4;
    context->err_recognition = AV_EF_EXPLODE; /* fail instead of hiding the damage */
    context->error_concealment = 0;
    return avcodec_open2(context, codec, NULL) == 0;
}

/* Copies the hardware's picture to memory, which waits until it is decoded. */
static int copy_back(struct wr_decoder *decoder, struct wr_picture *picture) {
    const AVFrame *frame = decoder->frame;
    AVFrame *copy = decoder->copy;
    const AVHWFramesContext *frames =
        frame->hw_frames_ctx ? (const AVHWFramesContext *)frame->hw_frames_ctx->data : NULL;
    /* FFmpeg leaves cropping at the left and top to us. The host never sends it. */
    if (!frames || frames->sw_format != AV_PIX_FMT_NV12 || frame->crop_left || frame->crop_top)
        return WRONG_FORMAT;
    if (copy->width != frame->width || copy->height != frame->height) {
        av_frame_unref(copy);
        copy->format = AV_PIX_FMT_NV12;
        copy->width = frame->width;
        copy->height = frame->height;
        if (av_frame_get_buffer(copy, 0) < 0) {
            av_frame_unref(copy);
            return NOT_STARTED;
        }
    }
    if (av_hwframe_transfer_data(copy, frame, 0) < 0)
        return HARDWARE;

    int columns = (copy->width + 1) / 2, rows = (copy->height + 1) / 2;
    for (int y = 0; y < rows; y++) {
        const uint8_t *from = copy->data[1] + (ptrdiff_t)y * copy->linesize[1];
        uint8_t *u = decoder->colors[0] + y * columns, *v = decoder->colors[1] + y * columns;
        int x = 0;
#ifdef FAST_SPLIT
        const __m128i low = _mm_set1_epi16(0xff);
        for (; x + 16 <= columns; x += 16) {
            __m128i a = _mm_loadu_si128((const __m128i *)(from + 2 * x));
            __m128i b = _mm_loadu_si128((const __m128i *)(from + 2 * x + 16));
            _mm_storeu_si128((__m128i *)(u + x),
                             _mm_packus_epi16(_mm_and_si128(a, low), _mm_and_si128(b, low)));
            _mm_storeu_si128((__m128i *)(v + x),
                             _mm_packus_epi16(_mm_srli_epi16(a, 8), _mm_srli_epi16(b, 8)));
        }
#endif
        for (; x < columns; x++) {
            u[x] = from[2 * x];
            v[x] = from[2 * x + 1];
        }
    }
    picture->planes[0] = copy->data[0];
    picture->planes[1] = decoder->colors[0];
    picture->planes[2] = decoder->colors[1];
    picture->strides[0] = copy->linesize[0];
    picture->strides[1] = picture->strides[2] = columns;
    picture->width = copy->width;
    picture->height = copy->height;
    return DECODED;
}

static int decode(struct wr_decoder *decoder, const uint8_t *data, int size,
                  struct wr_picture *picture) {
    AVFrame *frame = decoder->frame;
    if (!decoder->context && !start(decoder))
        return NOT_STARTED;
    decoder->refusal = DECODED;
    decoder->buffers = 0;
    memset(decoder->finished, 0, sizeof decoder->finished);

    /* Adds the zeroed padding that FFmpeg may read past the end. */
    if (av_new_packet(decoder->packet, size) < 0)
        return NOT_STARTED;
    memcpy(decoder->packet->data, data, size);
    int result = avcodec_send_packet(decoder->context, decoder->packet);
    av_packet_unref(decoder->packet);
    if (result == 0)
        result = avcodec_receive_frame(decoder->context, frame);
    if (decoder->refusal != DECODED)
        return decoder->refusal;
    if (result == AVERROR(EAGAIN))
        return decoder->context->has_b_frames ? REORDERED : NO_PICTURE;
    if (result < 0 || frame->decode_error_flags || (frame->flags & AV_FRAME_FLAG_CORRUPT))
        return decoder->device ? HARDWARE : DAMAGED;

    /* A change of only the color range does not reach choose_format. */
    if (frame->format != decoder->format || frame->color_range == AVCOL_RANGE_JPEG ||
        (frame->colorspace != AVCOL_SPC_BT709 && frame->colorspace != AVCOL_SPC_UNSPECIFIED))
        return WRONG_FORMAT;
    if (frame->width > MAX_WIDTH || frame->height > MAX_HEIGHT)
        return TOO_LARGE;
    if (decoder->device)
        return copy_back(decoder, picture);
    if (memchr(decoder->finished, 0, frame->height))
        return DAMAGED;
    /* The picture has one stride for both color planes. */
    if (frame->linesize[1] != frame->linesize[2])
        return DAMAGED;
    for (int i = 0; i < 3; i++) {
        /* Rust reads whole rows, so check that the last one is all there. */
        const AVBufferRef *buffer = av_frame_get_plane_buffer(frame, i);
        ptrdiff_t rows = i ? (frame->height + 1) / 2 : frame->height;
        if (!buffer || frame->linesize[i] <= 0 ||
            buffer->data + buffer->size - frame->data[i] < rows * frame->linesize[i])
            return DAMAGED;
        picture->planes[i] = frame->data[i];
        picture->strides[i] = frame->linesize[i];
    }
    picture->width = frame->width;
    picture->height = frame->height;
    return DECODED;
}

void wr_decoder_close(struct wr_decoder *decoder) {
    if (!decoder)
        return;
    avcodec_free_context(&decoder->context);
    av_packet_free(&decoder->packet);
    av_frame_free(&decoder->frame);
    av_frame_free(&decoder->copy);
    av_buffer_unref(&decoder->device);
    av_free(decoder);
}

/* Finds the hardware that FFmpeg knows by this name, and the format of its pictures. */
static int open_device(struct wr_decoder *decoder, const char *name) {
    enum AVHWDeviceType type = av_hwdevice_find_type_by_name(name);
    const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_H264);
    const AVCodecHWConfig *config;
    for (int i = 0; codec && (config = avcodec_get_hw_config(codec, i)); i++)
        if (config->device_type == type &&
            config->methods & AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX) {
            decoder->format = config->pix_fmt;
            return av_hwdevice_ctx_create(&decoder->device, type, NULL, NULL, 0) == 0;
        }
    return 0;
}

/* Decodes on the hardware with this name, or on the processor if it is NULL. Returns NULL if there
 * is no such hardware or not enough memory. */
struct wr_decoder *wr_decoder_open(const char *hardware) {
    struct wr_decoder *decoder = av_mallocz(sizeof *decoder);
    if (!decoder)
        return NULL;
    /* Damaged data would fill the log. The caller reports each error itself. */
    av_log_set_level(AV_LOG_QUIET);
    decoder->format = AV_PIX_FMT_YUV420P;
    decoder->packet = av_packet_alloc();
    decoder->frame = av_frame_alloc();
    decoder->copy = av_frame_alloc();
    if (decoder->packet && decoder->frame && decoder->copy &&
        (!hardware || open_device(decoder, hardware)))
        return decoder;
    wr_decoder_close(decoder);
    return NULL;
}

/* The picture stays valid until the next call. After an error the next frame must be a keyframe. */
int wr_decoder_decode(struct wr_decoder *decoder, const uint8_t *data, int size,
                      struct wr_picture *picture) {
    av_frame_unref(decoder->frame);
    int result = decode(decoder, data, size, picture);
    if (result != DECODED)
        avcodec_free_context(&decoder->context);
    return result;
}
