/* The few FFmpeg calls that decoding needs, behind a small interface for Rust.
 *
 * The frames come from the network, so any of them can be damaged. After every error the FFmpeg
 * decoder is thrown away, because damage can leave it a picture behind for good. The next call
 * starts a new one. H.264 has no checksum, so a few kinds of damage still look like good video.
 */

#include <libavcodec/avcodec.h>
#include <string.h>

/* Coded sizes are multiples of 16, so 1080 rows are coded as 1088. */
enum { MAX_WIDTH = 1920, MAX_HEIGHT = 1080, MAX_CODED_HEIGHT = 1088 };

/* These match `explain` in mod.rs. */
enum { DECODED, DAMAGED, TOO_LARGE, WRONG_FORMAT, NO_PICTURE, NOT_STARTED, REORDERED };

struct wr_decoder {
    AVCodecContext *context; /* NULL until the next frame starts it */
    AVPacket *packet;
    AVFrame *frame;
    int refusal; /* why choose_format refused, or DECODED */
    int buffers; /* pictures that FFmpeg asked for during this call */
    uint8_t finished[MAX_CODED_HEIGHT]; /* 1 for each row of pixels that was decoded */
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
        if (*formats == AV_PIX_FMT_YUV420P)
            return *formats;
    decoder->refusal = WRONG_FORMAT;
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
    context->opaque = decoder;
    context->get_format = choose_format;
    context->get_buffer2 = one_buffer;
    context->draw_horiz_band = rows_finished;
    context->flags |= AV_CODEC_FLAG_LOW_DELAY;
    context->thread_type = FF_THREAD_SLICE; /* frame threads would add a frame of delay each */
    context->thread_count = 4;
    context->err_recognition = AV_EF_EXPLODE; /* fail instead of hiding the damage */
    context->error_concealment = 0;
    return avcodec_open2(context, codec, NULL) == 0;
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
        return DAMAGED;

    /* A change of only the color range does not reach choose_format. */
    if (frame->format != AV_PIX_FMT_YUV420P || frame->color_range == AVCOL_RANGE_JPEG ||
        (frame->colorspace != AVCOL_SPC_BT709 && frame->colorspace != AVCOL_SPC_UNSPECIFIED))
        return WRONG_FORMAT;
    if (frame->width > MAX_WIDTH || frame->height > MAX_HEIGHT)
        return TOO_LARGE;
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
    av_free(decoder);
}

/* Returns NULL if there is not enough memory. */
struct wr_decoder *wr_decoder_open(void) {
    struct wr_decoder *decoder = av_mallocz(sizeof *decoder);
    if (!decoder)
        return NULL;
    /* Damaged data would fill the log. The caller reports each error itself. */
    av_log_set_level(AV_LOG_QUIET);
    decoder->packet = av_packet_alloc();
    decoder->frame = av_frame_alloc();
    if (decoder->packet && decoder->frame)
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
