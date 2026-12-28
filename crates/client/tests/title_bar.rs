//! Which clicks on the title bar open the session's menu instead of Windows' own.
#![cfg(windows)]

use windows::Win32::UI::WindowsAndMessaging::{
    HTCAPTION, HTCLOSE, HTSYSMENU, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCRBUTTONDOWN,
    WM_NCRBUTTONUP,
};
use wr_connect_client::title_bar::{Click, click};

#[test]
fn only_what_opens_the_menu_of_windows_is_taken() {
    let [title, icon, close] = [HTCAPTION, HTSYSMENU, HTCLOSE].map(|place| place as usize);
    assert_eq!(click(WM_NCRBUTTONDOWN, title), Click::Drop);
    assert_eq!(click(WM_NCRBUTTONUP, title), Click::OpenMenu);
    assert_eq!(click(WM_NCLBUTTONDOWN, icon), Click::OpenMenu);
    // Dragging, maximising and closing.
    assert_eq!(click(WM_NCLBUTTONDOWN, title), Click::Pass);
    assert_eq!(click(WM_NCLBUTTONDBLCLK, title), Click::Pass);
    assert_eq!(click(WM_NCLBUTTONDOWN, close), Click::Pass);
}
