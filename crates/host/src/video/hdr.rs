//! How bright Windows draws ordinary white when HDR is on.

use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{ERROR_SUCCESS, LUID};

/// For when Windows does not say. It is near the middle of the range that Windows offers.
pub const USUAL_WHITE: f32 = 2.5;

/// The value that ordinary white has in an HDR desktop image, where 1.0 is 80 nits. The owner
/// sets it with "SDR content brightness" in Windows.
pub fn white_level(monitor: &[u16; 32]) -> Option<f32> {
    ask(monitor).filter(|level| *level > 0.0)
}

fn ask(monitor: &[u16; 32]) -> Option<f32> {
    let (mut paths, mut modes) = (0, 0);
    // SAFETY: valid out pointers. The arrays are as long as the counts passed with them, and
    // each request's header holds the size of its own structure.
    unsafe {
        let which = QDC_ONLY_ACTIVE_PATHS;
        if GetDisplayConfigBufferSizes(which, &mut paths, &mut modes) != ERROR_SUCCESS {
            return None;
        }
        let mut path_list = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode_list = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        let read = QueryDisplayConfig(
            which,
            &mut paths,
            path_list.as_mut_ptr(),
            &mut modes,
            mode_list.as_mut_ptr(),
            None,
        );
        if read != ERROR_SUCCESS {
            return None;
        }
        path_list.truncate(paths as usize);
        for path in path_list {
            let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: header::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(
                    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    path.sourceInfo.adapterId,
                    path.sourceInfo.id,
                ),
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo((&raw mut name).cast()) != 0
                || name.viewGdiDeviceName != *monitor
            {
                continue;
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: header::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(
                    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    path.targetInfo.adapterId,
                    path.targetInfo.id,
                ),
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo((&raw mut white).cast()) == 0 {
                return Some(white.SDRWhiteLevel as f32 / 1000.0);
            }
        }
    }
    None
}

fn header<T>(
    kind: DISPLAYCONFIG_DEVICE_INFO_TYPE,
    adapter: LUID,
    id: u32,
) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: size_of::<T>() as u32,
        adapterId: adapter,
        id,
    }
}
