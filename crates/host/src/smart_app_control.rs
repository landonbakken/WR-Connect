//! Smart App Control blocks programs that are not signed, which these are. It is only ever read.
//!
//! The values are documented at
//! <https://learn.microsoft.com/windows/apps/develop/smart-app-control/test-your-app-with-smart-app-control>.

pub const REGISTRY_KEY: &str = r"SYSTEM\CurrentControlSet\Control\CI\Policy";
pub const REGISTRY_VALUE: &str = "VerifiedAndReputablePolicyState";

/// What to tell the owner before installing. `state` is the registry value, `None` if Windows
/// has none. Returns nothing when it is off.
pub fn warning(state: Option<u32>) -> Option<String> {
    let found = match state {
        None | Some(0) => return None,
        Some(1) => {
            "Smart App Control is ON. It can block WR-Connect and its updates, because they are \
             not signed."
        }
        Some(2) => {
            "Smart App Control is in evaluation mode. Windows may turn it on by itself later, \
             and then it can block WR-Connect and its updates, because they are not signed."
        }
        Some(_) => {
            "Smart App Control is in a state this program does not know. It may block \
             WR-Connect, which is not signed."
        }
    };
    Some(format!(
        "WARNING: {found}\nThis program does not change it. You can see it under Windows \
         Security, App & browser control."
    ))
}
