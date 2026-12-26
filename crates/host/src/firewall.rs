//! The one Windows Firewall rule that lets clients reach the host. No other rule is ever
//! changed, and neither is the firewall itself.

use std::net::Ipv4Addr;
use std::path::Path;

/// How the rule is found again, so it never changes.
pub const RULE_NAME: &str = "WR-Connect (UDP-In)";
const DESCRIPTION: &str = "Lets your other computers reach WR-Connect on this PC. WR-Connect \
                           puts this rule back if it is changed.";
const TAILSCALE: &str = "100.64.0.0/10";
const LOCAL_NETWORK: &str = "LocalSubnet";
const UDP: i32 = 17;
/// Private, public and domain networks, and any added later.
const ALL_PROFILES: i32 = i32::MAX;

/// Everything about a rule that decides what it lets in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub program: String,
    pub service: String,
    pub protocol: i32,
    pub local_ports: String,
    pub remote_ports: String,
    pub local_addresses: String,
    pub remote_addresses: String,
    pub interface_types: String,
    /// Limited to some network adapters by name.
    pub some_interfaces: bool,
    pub profiles: i32,
    pub inbound: bool,
    pub allow: bool,
    pub enabled: bool,
    /// Lets in traffic that came through a NAT tunnel from anywhere.
    pub edge_traversal: bool,
}

impl Rule {
    /// The rule there should be: UDP to this port of this program, from Tailscale, and with
    /// `lan` also from the local network.
    pub fn wanted(program: &Path, port: u16, lan: bool) -> Self {
        Self {
            program: program.to_string_lossy().into_owned(),
            service: String::new(),
            protocol: UDP,
            local_ports: port.to_string(),
            remote_ports: "*".into(),
            local_addresses: "*".into(),
            remote_addresses: if lan {
                format!("{TAILSCALE},{LOCAL_NETWORK}")
            } else {
                TAILSCALE.into()
            },
            interface_types: "All".into(),
            some_interfaces: false,
            profiles: ALL_PROFILES,
            inbound: true,
            allow: true,
            enabled: true,
            edge_traversal: false,
        }
    }

    /// Whether both let in the same. Windows writes some values its own way.
    pub fn same_as(&self, other: &Self) -> bool {
        self.plain() == other.plain()
    }

    fn plain(&self) -> Self {
        Self {
            program: self.program.to_lowercase(),
            interface_types: self.interface_types.to_lowercase(),
            local_addresses: plain_addresses(&self.local_addresses),
            remote_addresses: plain_addresses(&self.remote_addresses),
            ..self.clone()
        }
    }
}

/// Sorted, in lower case, and with "/255.192.0.0" as "/10".
fn plain_addresses(list: &str) -> String {
    let mut parts: Vec<String> = list
        .split(',')
        .map(|part| {
            let part = part.trim().to_lowercase();
            let prefix = part.split_once('/').and_then(|(address, mask)| {
                let mask = u32::from(mask.parse::<Ipv4Addr>().ok()?);
                // Only ones, then only zeros.
                (mask.leading_ones() + mask.trailing_zeros() == u32::BITS)
                    .then(|| format!("{address}/{}", mask.leading_ones()))
            });
            prefix.unwrap_or(part)
        })
        .collect();
    parts.sort_unstable();
    parts.join(",")
}

#[cfg(windows)]
pub use windows_only::{Ensured, as_windows_stores_it, ensure, remove};

#[cfg(windows)]
mod windows_only {
    use super::{DESCRIPTION, RULE_NAME, Rule};
    use windows::Win32::Foundation::{E_ACCESSDENIED, ERROR_SERVICE_DISABLED, WIN32_ERROR};
    use windows::Win32::NetworkManagement::WindowsFirewall::{
        INetFwPolicy2, INetFwRule, NET_FW_ACTION_ALLOW, NET_FW_ACTION_BLOCK,
        NET_FW_MODIFY_STATE_GP_OVERRIDE, NET_FW_MODIFY_STATE_INBOUND_BLOCKED, NET_FW_RULE_DIR_IN,
        NET_FW_RULE_DIR_OUT, NetFwPolicy2, NetFwRule,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize, IDispatch,
    };
    use windows::Win32::System::Ole::IEnumVARIANT;
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::{BSTR, Error, Interface, Result};
    use wr_connect_update::Outcome;

    /// `EPT_S_NOT_REGISTERED`: nothing answers for the firewall, because its service is stopped.
    const NOBODY_ANSWERS: WIN32_ERROR = WIN32_ERROR(1753);

    pub struct Ensured {
        /// The rule was missing, wrong or there twice.
        pub changed: bool,
        /// The rule is right, but Windows says that it has no effect at the moment.
        pub warning: Option<&'static str>,
    }

    /// Makes sure that exactly this rule is there. Changes nothing if it already is.
    pub fn ensure(wanted: &Rule) -> Outcome<Ensured> {
        let what = |e| explain("add the firewall rule", e);
        let firewall = Firewall::open().map_err(what)?;
        let found = firewall.ours().map_err(what)?;
        let changed = !matches!(&found[..], [one] if one.same_as(wanted));
        if changed {
            // Not edited in place, because a rule has more settings than are compared here.
            firewall.remove(found.len())?;
            firewall.add(wanted).map_err(what)?;
        }
        Ok(Ensured {
            changed,
            warning: firewall.warning().map_err(what)?,
        })
    }

    /// Removes the rule, if it is there.
    pub fn remove() -> Outcome<()> {
        let what = |e| explain("remove the firewall rule", e);
        let firewall = Firewall::open().map_err(what)?;
        let found = firewall.ours().map_err(what)?;
        firewall.remove(found.len())
    }

    /// The rule after Windows has read it and written it its own way. Changes nothing on the PC:
    /// the rule is never added. For tests.
    pub fn as_windows_stores_it(rule: &Rule) -> Outcome<Rule> {
        let _com = Com::start();
        build(rule)
            .and_then(|rule| read(&rule))
            .map_err(|e| explain("prepare the firewall rule", e))
    }

    fn explain(what: &str, error: Error) -> String {
        let why = if error.code() == E_ACCESSDENIED {
            "that needs administrator rights.".into()
        } else if error.code() == ERROR_SERVICE_DISABLED.to_hresult()
            || error.code() == NOBODY_ANSWERS.to_hresult()
        {
            "the Windows Defender Firewall service is not running. Turn it on again.".into()
        } else {
            error.to_string()
        };
        format!("Could not {what} \"{RULE_NAME}\": {why}")
    }

    /// Lets this thread use COM until dropped.
    struct Com(bool);

    impl Com {
        fn start() -> Self {
            // SAFETY: ended once in `drop` if it worked. If not, this thread already uses COM in
            // another way, which is fine too.
            Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
        }
    }

    impl Drop for Com {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: matches the start.
                unsafe { CoUninitialize() };
            }
        }
    }

    /// The fields are dropped in this order, so COM ends last.
    struct Firewall {
        policy: INetFwPolicy2,
        _com: Com,
    }

    // SAFETY, for every call below: COM is running on this thread for as long as the object
    // exists, and all strings and out values outlive the calls.
    impl Firewall {
        fn open() -> Result<Self> {
            let com = Com::start();
            // SAFETY: as above.
            let policy = unsafe { CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER) }?;
            Ok(Self { policy, _com: com })
        }

        /// Every rule with our name. Windows allows more than one.
        fn ours(&self) -> Result<Vec<Rule>> {
            let mut found = Vec::new();
            // SAFETY: as above.
            unsafe {
                let all: IEnumVARIANT = self.policy.Rules()?._NewEnum()?.cast()?;
                loop {
                    let mut item = [VARIANT::default()];
                    let mut count = 0;
                    all.Next(&mut item, &mut count).ok()?;
                    if count == 0 {
                        return Ok(found);
                    }
                    let rule: INetFwRule = IDispatch::try_from(&item[0])?.cast()?;
                    if rule.Name()? == RULE_NAME {
                        found.push(read(&rule)?);
                    }
                }
            }
        }

        fn add(&self, rule: &Rule) -> Result<()> {
            // SAFETY: as above.
            unsafe { self.policy.Rules()?.Add(&build(rule)?) }
        }

        /// Each call removes one of the rules with our name.
        fn remove(&self, count: usize) -> Outcome<()> {
            let what = |e| explain("remove the firewall rule", e);
            for _ in 0..count {
                // SAFETY: as above.
                unsafe {
                    self.policy
                        .Rules()
                        .and_then(|all| all.Remove(&BSTR::from(RULE_NAME)))
                }
                .map_err(what)?;
            }
            if count > 0 && !self.ours().map_err(what)?.is_empty() {
                return Err(format!(
                    "Windows kept a firewall rule named \"{RULE_NAME}\". Whoever manages this PC \
                     may have set it. Remove it in Windows Defender Firewall."
                ));
            }
            Ok(())
        }

        fn warning(&self) -> Result<Option<&'static str>> {
            // SAFETY: as above.
            let state = unsafe { self.policy.LocalPolicyModifyState() }?;
            Ok(match state {
                NET_FW_MODIFY_STATE_GP_OVERRIDE => Some(
                    "Whoever manages this PC decides its firewall rules, so Windows may ignore \
                     the rule for WR-Connect, and other computers may not reach it.",
                ),
                NET_FW_MODIFY_STATE_INBOUND_BLOCKED => Some(
                    "Windows Firewall blocks all incoming connections, also allowed ones, so \
                     other computers cannot reach WR-Connect. In Windows Security, open Firewall \
                     & network protection, then your network, and clear \"Blocks all incoming \
                     connections\".",
                ),
                _ => None,
            })
        }
    }

    /// Makes a rule in memory only.
    fn build(rule: &Rule) -> Result<INetFwRule> {
        // SAFETY: the callers have started COM, and all strings outlive the calls. The protocol
        // is set before the ports, which Windows checks against it.
        unsafe {
            let made: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)?;
            made.SetName(&BSTR::from(RULE_NAME))?;
            made.SetDescription(&BSTR::from(DESCRIPTION))?;
            made.SetApplicationName(&BSTR::from(&rule.program))?;
            made.SetProtocol(rule.protocol)?;
            made.SetLocalPorts(&BSTR::from(&rule.local_ports))?;
            made.SetRemotePorts(&BSTR::from(&rule.remote_ports))?;
            made.SetLocalAddresses(&BSTR::from(&rule.local_addresses))?;
            made.SetRemoteAddresses(&BSTR::from(&rule.remote_addresses))?;
            made.SetInterfaceTypes(&BSTR::from(&rule.interface_types))?;
            made.SetProfiles(rule.profiles)?;
            made.SetDirection(if rule.inbound {
                NET_FW_RULE_DIR_IN
            } else {
                NET_FW_RULE_DIR_OUT
            })?;
            made.SetAction(if rule.allow {
                NET_FW_ACTION_ALLOW
            } else {
                NET_FW_ACTION_BLOCK
            })?;
            made.SetEdgeTraversal(rule.edge_traversal.into())?;
            made.SetEnabled(rule.enabled.into())?;
            Ok(made)
        }
    }

    fn text(value: BSTR) -> String {
        String::from_utf16_lossy(&value)
    }

    fn read(rule: &INetFwRule) -> Result<Rule> {
        // SAFETY: the callers have started COM.
        unsafe {
            Ok(Rule {
                program: text(rule.ApplicationName()?),
                service: text(rule.ServiceName()?),
                protocol: rule.Protocol()?,
                local_ports: text(rule.LocalPorts()?),
                remote_ports: text(rule.RemotePorts()?),
                local_addresses: text(rule.LocalAddresses()?),
                remote_addresses: text(rule.RemoteAddresses()?),
                interface_types: text(rule.InterfaceTypes()?),
                some_interfaces: !rule.Interfaces()?.is_empty(),
                profiles: rule.Profiles()?,
                inbound: rule.Direction()? == NET_FW_RULE_DIR_IN,
                allow: rule.Action()? == NET_FW_ACTION_ALLOW,
                enabled: rule.Enabled()?.as_bool(),
                edge_traversal: rule.EdgeTraversal()?.as_bool(),
            })
        }
    }
}
