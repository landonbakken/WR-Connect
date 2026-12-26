//! Which of this PC's addresses the host listens on. Addresses are private: never log them.

use std::net::Ipv4Addr;
use wr_connect_update::Outcome;

/// One network adapter, as Windows describes it.
pub struct Adapter {
    pub name: String,
    pub description: String,
    /// Connected and working.
    pub up: bool,
    pub addresses: Vec<Ipv4Addr>,
}

impl Adapter {
    fn is_tailscale(&self) -> bool {
        [&self.name, &self.description]
            .iter()
            .any(|text| text.to_ascii_lowercase().contains("tailscale"))
    }
}

/// 100.64.0.0/10. Some internet providers use it too, so the adapter's name counts as well.
fn in_tailscale_range(address: Ipv4Addr) -> bool {
    let [first, second, ..] = address.octets();
    first == 100 && second & 0xc0 == 64
}

/// The address to listen on. With `lan` it is every address of the PC, and only the firewall
/// rule limits who gets through. The error says what the owner can do.
pub fn choose(adapters: &[Adapter], lan: bool) -> Outcome<Ipv4Addr> {
    if lan {
        return Ok(Ipv4Addr::UNSPECIFIED);
    }
    let mut tailscale = adapters
        .iter()
        .filter(|adapter| adapter.is_tailscale())
        .peekable();
    if tailscale.peek().is_none() {
        return Err(
            "Tailscale was not found on this PC. Install it, or start it if it is \
                    installed."
                .into(),
        );
    }
    tailscale
        .filter(|adapter| adapter.up)
        .flat_map(|adapter| &adapter.addresses)
        .copied()
        .find(|address| in_tailscale_range(*address))
        .ok_or_else(|| {
            "Tailscale is on this PC but not connected. Open Tailscale, sign in and connect.".into()
        })
}

#[cfg(windows)]
pub use windows_only::adapters;

#[cfg(windows)]
mod windows_only {
    use super::Adapter;
    use std::net::Ipv4Addr;
    use windows::Win32::Foundation::{
        ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, ERROR_SUCCESS, WIN32_ERROR,
    };
    use windows::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
    use wr_connect_update::Outcome;

    /// The adapters of this PC, with their IPv4 addresses.
    pub fn adapters() -> Outcome<Vec<Adapter>> {
        // Windows says how much it needs. That can grow before the next call.
        let mut bytes = 16 * 1024u32;
        for _ in 0..4 {
            // Of u64, because the structures in it must be aligned.
            let mut buffer = vec![0u64; bytes.div_ceil(8) as usize];
            let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
            // SAFETY: the buffer is at least as large as `bytes` says.
            let result = unsafe {
                GetAdaptersAddresses(
                    AF_INET.0.into(),
                    GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                    None,
                    Some(first),
                    &mut bytes,
                )
            };
            match WIN32_ERROR(result) {
                // SAFETY: Windows filled the buffer, which outlives the call.
                ERROR_SUCCESS => return Ok(unsafe { read(first) }),
                ERROR_NO_DATA => return Ok(Vec::new()),
                ERROR_BUFFER_OVERFLOW => {}
                error => {
                    return Err(format!(
                        "Windows did not list the network adapters: {}",
                        error.to_hresult().message()
                    ));
                }
            }
        }
        Err("Windows did not list the network adapters, because they kept changing.".into())
    }

    /// # Safety
    /// `next` must be null or the start of a list that `GetAdaptersAddresses` made.
    unsafe fn read(mut next: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<Adapter> {
        let mut found = Vec::new();
        // SAFETY: every pointer is null or points into the same list. Asked for IPv4 only, so
        // every address is a SOCKADDR_IN, and its family is checked first anyway.
        unsafe {
            while let Some(adapter) = next.as_ref() {
                let mut addresses = Vec::new();
                let mut unicast = adapter.FirstUnicastAddress;
                while let Some(address) = unicast.as_ref() {
                    if let Some(socket) = address.Address.lpSockaddr.as_ref()
                        && socket.sa_family == AF_INET
                    {
                        let socket = address.Address.lpSockaddr.cast::<SOCKADDR_IN>();
                        // In network order, which is the order of the bytes in memory.
                        let bytes = (*socket).sin_addr.S_un.S_addr.to_ne_bytes();
                        addresses.push(Ipv4Addr::from(bytes));
                    }
                    unicast = address.Next;
                }
                found.push(Adapter {
                    name: adapter.FriendlyName.to_string().unwrap_or_default(),
                    description: adapter.Description.to_string().unwrap_or_default(),
                    up: adapter.OperStatus == IfOperStatusUp,
                    addresses,
                });
                next = adapter.Next;
            }
        }
        found
    }
}
