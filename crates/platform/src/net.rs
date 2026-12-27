//! Connection, Wi-Fi networks, Bluetooth.
use crate::Post;
use std::sync::mpsc::{channel, Sender};
use std::time::Duration;
use windows::core::*;
use windows::Devices::Bluetooth::*;
use windows::Devices::Enumeration::*;
use windows::Devices::Radios::*;
use windows::Networking::Connectivity::*;
use windows::Win32::Devices::Properties::DEVPKEY_Device_FriendlyName;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::*;
use windows::Win32::NetworkManagement::WiFi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Wifi {
    pub ssid: String,
    /// 0–100.
    pub signal: u32,
    pub secure: bool,
    pub known: bool,
    pub connected: bool,
    /// What Windows calls it; not always the name of the network.
    pub profile: String,
}
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Bluetooth {
    pub id: String,
    pub mac: String,
    pub name: String,
    pub connected: bool,
    pub battery: Option<u8>,
}
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Net {
    pub online: bool,
    /// Name of the connection; the network's name on Wi-Fi.
    pub name: String,
    pub wireless: bool,
    /// 0–4.
    pub bars: u8,
    /// `None`: this computer has no such radio.
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    /// True when Windows Airplane Mode is enabled.
    pub airplane: bool,
    pub networks: Vec<Wifi>,
    /// Windows wants the location permission before it lists networks.
    pub blocked: bool,
    /// The network that could not be joined last time.
    pub failed: Option<String>,
    pub devices: Vec<Bluetooth>,
    /// Bluetooth device currently connecting (`true`) or disconnecting (`false`), by device `id`.
    pub bt_busy: Option<(String, bool)>,
    /// Short note from the last Bluetooth connect/disconnect attempt.
    pub bt_note: Option<String>,
}
#[derive(Clone, Debug)]
pub enum Cmd {
    Refresh,
    /// Look around for networks and devices.
    Scan,
    WifiPower(bool),
    BluetoothPower(bool),
    Connect(String, Option<String>),
    /// See whether joining this network has worked; so many looks are left.
    Check(String, u8),
    Disconnect,
    Forget(String),
    BluetoothToggle {
        id: String,
        mac: String,
        name: String,
        connect: bool,
    },
    BluetoothRemove(String),
    BluetoothDone(Option<String>),
}

fn radio(kind: RadioKind) -> Option<Radio> {
    Radio::GetRadiosAsync().ok()?.join().ok()?.into_iter().find(|r| r.Kind().is_ok_and(|k| k == kind))
}
fn power(kind: RadioKind, on: bool) {
    let _ = Radio::RequestAccessAsync().and_then(|a| a.join());
    if let Some(r) = radio(kind) {
        let _ = r.SetStateAsync(if on { RadioState::On } else { RadioState::Off }).and_then(|a| a.join());
    }
}

fn airplane_mode() -> bool {
    let mut val = 0u32;
    let mut size = size_of::<u32>() as u32;
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SYSTEM\CurrentControlSet\Control\RadioManagement\SystemRadioState"),
            None,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut val as *mut _ as _),
            Some(&mut size),
        )
        .is_ok()
            && val != 0
    }
}

fn status(n: &mut Net) {
    (n.online, n.name, n.wireless, n.bars) = (false, String::new(), false, 0);
    let Ok(p) = NetworkInformation::GetInternetConnectionProfile() else { return };
    n.online = p.GetNetworkConnectivityLevel().is_ok_and(|l| l == NetworkConnectivityLevel::InternetAccess);
    n.wireless = p.IsWlanConnectionProfile().unwrap_or(false);
    n.name = p.ProfileName().map(|s| s.to_string()).unwrap_or_default();
    n.bars = p.GetSignalBars().and_then(|b| b.Value()).unwrap_or(4).min(4);
}

struct Wlan {
    handle: HANDLE,
    interface: GUID,
}
impl Wlan {
    fn open() -> Option<Wlan> {
        unsafe {
            let (mut v, mut h) = (0, HANDLE::default());
            if WlanOpenHandle(2, None, &mut v, &mut h) != 0 {
                return None;
            }
            let mut l = std::ptr::null_mut();
            let mut w = Wlan { handle: h, interface: GUID::zeroed() };
            if WlanEnumInterfaces(h, None, &mut l) != 0 || l.is_null() {
                return None;
            }
            let found = (*l).dwNumberOfItems > 0;
            if found {
                w.interface = (*l).InterfaceInfo[0].InterfaceGuid;
            }
            WlanFreeMemory(l as _);
            found.then_some(w)
        }
    }
    fn list(&self) -> std::result::Result<Vec<Wifi>, u32> {
        unsafe {
            let mut l = std::ptr::null_mut();
            let r = WlanGetAvailableNetworkList(self.handle, &self.interface, 0, None, &mut l);
            if r != 0 || l.is_null() {
                return Err(r);
            }
            let mut out: Vec<Wifi> = vec![];
            for n in std::slice::from_raw_parts((*l).Network.as_ptr(), (*l).dwNumberOfItems as usize) {
                let s = &n.dot11Ssid;
                let ssid = String::from_utf8_lossy(&s.ucSSID[..(s.uSSIDLength as usize).min(32)]).into_owned();
                if ssid.is_empty() {
                    continue;
                }
                let w = Wifi {
                    ssid,
                    signal: n.wlanSignalQuality,
                    secure: n.bSecurityEnabled.as_bool(),
                    known: n.dwFlags & 2 != 0,
                    connected: n.dwFlags & 1 != 0,
                    profile: crate::util::text(&n.strProfileName),
                };
                match out.iter_mut().find(|o| o.ssid == w.ssid) {
                    Some(o) => {
                        o.signal = o.signal.max(w.signal);
                        o.known |= w.known;
                        // Two different ones can have the same name. Better to ask for a password in vain.
                        o.secure |= w.secure;
                        if o.profile.is_empty() {
                            o.profile = w.profile;
                        }
                        o.connected |= w.connected;
                    }
                    None => out.push(w),
                }
            }
            WlanFreeMemory(l as _);
            out.sort_by_key(|w| (!w.connected, !w.known, std::cmp::Reverse(w.signal)));
            Ok(out)
        }
    }
    /// Saved Wi-Fi profiles on this PC: works even when Windows blocks live scanning (Location off).
    fn saved_profiles(&self, connected_name: &str) -> Vec<Wifi> {
        unsafe {
            let mut l = std::ptr::null_mut();
            if WlanGetProfileList(self.handle, &self.interface, None, &mut l) != 0 || l.is_null() {
                return vec![];
            }
            let mut out: Vec<Wifi> = vec![];
            for p in std::slice::from_raw_parts((*l).ProfileInfo.as_ptr(), (*l).dwNumberOfItems as usize) {
                let name = crate::util::text(&p.strProfileName);
                if name.is_empty() || out.iter().any(|w| w.profile == name) {
                    continue;
                }
                let connected = !connected_name.is_empty() && name.eq_ignore_ascii_case(connected_name);
                out.push(Wifi { ssid: name.clone(), signal: if connected { 85 } else { 55 }, secure: true, known: true, connected, profile: name });
            }
            WlanFreeMemory(l as _);
            out.sort_by_key(|w| (!w.connected, w.ssid.to_lowercase()));
            out
        }
    }
    /// `true` when a new password is being tried.
    fn connect(&self, ssid: &str, password: Option<&str>) -> bool {
        let save = |xml: String, replace: bool| unsafe {
            let mut why = 0;
            WlanSetProfile(self.handle, &self.interface, 0, &HSTRING::from(xml), None, replace, None, &mut why);
        };
        let profile_name = match self.list() {
            Ok(list) => match list.iter().find(|w| w.ssid == ssid) {
                Some(w) => match password {
                    Some(p) => {
                        save(profile(ssid, p), true);
                        ssid.to_string()
                    }
                    None if w.known => w.profile.clone(),
                    None if !w.secure => {
                        save(profile(ssid, ""), false);
                        ssid.to_string()
                    }
                    None => return false,
                },
                None => return false,
            },
            // Location blocked: still allow connecting directly to any saved Wi-Fi profile.
            Err(_) => match password {
                Some(p) => {
                    save(profile(ssid, p), true);
                    ssid.to_string()
                }
                None => ssid.to_string(),
            },
        };
        let name = HSTRING::from(profile_name);
        let c = WLAN_CONNECTION_PARAMETERS { wlanConnectionMode: wlan_connection_mode_profile, strProfile: PCWSTR(name.as_ptr()), dot11BssType: dot11_BSS_type_any, ..Default::default() };
        unsafe { WlanConnect(self.handle, &self.interface, &c, None) };
        password.is_some()
    }
    fn forget(&self, profile: &str) {
        unsafe {
            WlanDeleteProfile(self.handle, &self.interface, &HSTRING::from(profile), None);
        }
    }
}
impl Drop for Wlan {
    fn drop(&mut self) {
        unsafe {
            WlanCloseHandle(self.handle, None);
        }
    }
}
fn profile(ssid: &str, password: &str) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let security = if password.is_empty() {
        "<authEncryption><authentication>open</authentication><encryption>none</encryption><useOneX>false</useOneX></authEncryption>".to_string()
    } else {
        format!("<authEncryption><authentication>WPA2PSK</authentication><encryption>AES</encryption><useOneX>false</useOneX></authEncryption><sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>", esc(password))
    };
    // Anybody can put up an open network with the same name, so those are never joined unasked.
    let mode = if password.is_empty() { "manual" } else { "auto" };
    let s = esc(ssid);
    format!("<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{s}</name><SSIDConfig><SSID><name>{s}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>{mode}</connectionMode><MSM><security>{security}</security></MSM></WLANProfile>")
}

fn normalize_mac(s: &str) -> String {
    let hex: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() == 12 {
        hex.to_ascii_uppercase()
    } else {
        String::new()
    }
}

fn endpoint_name(label: &str) -> &str {
    let inner = label.split_once('(').and_then(|(_, r)| r.strip_suffix(')')).unwrap_or(label);
    let inner = match inner.split_once("- ") {
        Some((n, rest)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => rest,
        _ => inner,
    };
    [" Hands-Free AG Audio", " Hands-Free", " Stereo"].iter().find_map(|s| inner.strip_suffix(s)).unwrap_or(inner)
}

fn matches_bt_endpoint(dev_id: &str, label: &str, mac: &str, name: &str) -> bool {
    (!mac.is_empty() && dev_id.to_ascii_uppercase().contains(mac)) || (!name.is_empty() && endpoint_name(label).eq_ignore_ascii_case(name))
}

fn is_bt_audio_topo(dev_id: &str) -> bool {
    let up = dev_id.to_ascii_uppercase();
    up.contains("BTHENUM") || up.contains("BTHHFENUM") || up.contains("BTHLE")
}

fn active_bt_audio_endpoints() -> Vec<(String, String)> {
    let mut out = vec![];
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(all) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
        let Ok(ends) = all.EnumAudioEndpoints(eAll, DEVICE_STATE_ACTIVE) else { return out };
        let key = PROPERTYKEY { fmtid: DEVPKEY_Device_FriendlyName.fmtid, pid: DEVPKEY_Device_FriendlyName.pid };
        for i in 0..ends.GetCount().unwrap_or(0) {
            let _ = (|| -> Result<()> {
                let end = ends.Item(i)?;
                let label = end.OpenPropertyStore(STGM_READ)?.GetValue(&key)?.to_string();
                let topology: IDeviceTopology = end.Activate(CLSCTX_ALL, None)?;
                let filter: IPart = topology.GetConnector(0)?.GetConnectedTo()?.cast()?;
                let dev_id = crate::util::take(filter.GetTopologyObject()?.GetDeviceId()?);
                if is_bt_audio_topo(&dev_id) {
                    out.push((dev_id, label));
                }
                Ok(())
            })();
        }
    }
    out
}

/// Asks Windows' Bluetooth audio driver (`KSPROPSETID_BtAudio`) to connect or disconnect a paired headset/speaker.
fn bt_audio_ks(mac: &str, name: &str, connect: bool) -> u32 {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(all) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return 0 };
        let Ok(ends) = all.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATEMASK_ALL)) else { return 0 };
        let key = PROPERTYKEY { fmtid: DEVPKEY_Device_FriendlyName.fmtid, pid: DEVPKEY_Device_FriendlyName.pid };
        let mut done = 0u32;
        for i in 0..ends.GetCount().unwrap_or(0) {
            let one = (|| -> Result<()> {
                let end = ends.Item(i)?;
                let label = end.OpenPropertyStore(STGM_READ)?.GetValue(&key)?.to_string();
                let topology: IDeviceTopology = end.Activate(CLSCTX_ALL, None)?;
                let filter: IPart = topology.GetConnector(0)?.GetConnectedTo()?.cast()?;
                let id_pwstr = filter.GetTopologyObject()?.GetDeviceId()?;
                let dev_id = id_pwstr.to_string().unwrap_or_default();
                let matched = matches_bt_endpoint(&dev_id, &label, mac, name);
                if !matched {
                    CoTaskMemFree(Some(id_pwstr.0 as _));
                    return Err(Error::empty());
                }
                let driver = all.GetDevice(PCWSTR(id_pwstr.0));
                CoTaskMemFree(Some(id_pwstr.0 as _));
                let control: IKsControl = driver?.Activate(CLSCTX_ALL, None)?;
                let mut property = KSIDENTIFIER::default();
                property.Anonymous.Anonymous = KSIDENTIFIER_0_0 {
                    Set: KSPROPSETID_BtAudio,
                    Id: if connect { 0 } else { 1 }, // KSPROPERTY_ONESHOT_RECONNECT / DISCONNECT
                    Flags: KSPROPERTY_TYPE_GET,
                };
                let mut got = 0u32;
                control.KsProperty(&property, size_of::<KSIDENTIFIER>() as u32, std::ptr::null_mut(), 0, &mut got)
            })();
            if one.is_ok() {
                done += 1;
            }
        }
        done
    }
}

fn paired() -> Vec<Bluetooth> {
    const CONNECTED: &HSTRING = h!("System.Devices.Aep.IsConnected");
    const ADDRESS: &HSTRING = h!("System.Devices.Aep.DeviceAddress");
    const BATTERY: &HSTRING = h!("{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2");
    let active_audio = active_bt_audio_endpoints();
    let ask = |selector: Result<HSTRING>| -> Result<Vec<Bluetooth>> {
        let props: windows_collections::IIterable<HSTRING> = vec![CONNECTED.clone(), ADDRESS.clone()].into();
        let all = DeviceInformation::FindAllAsyncAqsFilterAndAdditionalProperties(&selector?, &props)?.join()?;
        Ok(all
            .into_iter()
            .filter_map(|d| {
                let id = d.Id().ok()?.to_string();
                let name = d.Name().ok()?.to_string();
                let p = d.Properties().ok()?;
                let winrt_on = p.Lookup(CONNECTED).ok().and_then(|v| v.cast::<windows::Foundation::IReference<bool>>().ok()?.Value().ok()).unwrap_or(false);
                let addr = p.Lookup(ADDRESS).ok().and_then(|v| v.cast::<windows::Foundation::IReference<HSTRING>>().ok()?.Value().ok()).map(|s| s.to_string()).unwrap_or_default();
                let mac = normalize_mac(&addr);
                let connected = winrt_on || active_audio.iter().any(|(dev_id, label)| matches_bt_endpoint(dev_id, label, &mac, &name));
                Some(Bluetooth { id, mac, name, connected, battery: None })
            })
            .collect())
    };
    let mut out = ask(BluetoothDevice::GetDeviceSelectorFromPairingState(true)).unwrap_or_default();
    for d in ask(BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)).unwrap_or_default() {
        match out.iter_mut().find(|o| (!d.mac.is_empty() && o.mac == d.mac) || o.name == d.name) {
            Some(o) => {
                o.connected |= d.connected;
                if o.mac.is_empty() {
                    o.mac = d.mac;
                }
            }
            None => out.push(d),
        }
    }
    // Battery levels hang on a driver-level device with a similar name.
    if out.iter().any(|d| d.connected) {
        let levels = || -> Result<Vec<(String, u8)>> {
            let props: windows_collections::IIterable<HSTRING> = vec![BATTERY.clone()].into();
            let all = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(h!("System.Devices.DeviceInstanceId:~<\"BTH\""), &props, DeviceInformationKind::Device)?.join()?;
            Ok(all
                .into_iter()
                .filter_map(|d| {
                    let v = d.Properties().ok()?.Lookup(BATTERY).ok()?.cast::<windows::Foundation::IReference<u8>>().ok()?.Value().ok()?;
                    Some((d.Name().ok()?.to_string(), v))
                })
                .collect())
        };
        for (name, v) in levels().unwrap_or_default() {
            if let Some(d) = out.iter_mut().find(|d| d.connected && name.starts_with(&d.name)) {
                d.battery = Some(v.min(100));
            }
        }
    }
    out.retain(|d| !d.name.is_empty());
    out.sort_by_key(|d| (!d.connected, d.name.to_lowercase()));
    out
}

pub fn start(post: Post<Net>) -> Sender<Cmd> {
    let (tx, rx) = channel();
    let own = tx.clone();
    crate::util::thread("network", move || {
        let send = own.clone();
        let _ = NetworkInformation::NetworkStatusChanged(&NetworkStatusChangedEventHandler::new(move |_| {
            let _ = send.send(Cmd::Refresh);
            Ok(())
        }));
        for kind in [RadioKind::WiFi, RadioKind::Bluetooth] {
            if let Some(r) = radio(kind) {
                let send = own.clone();
                let _ = r.StateChanged(&windows::Foundation::TypedEventHandler::new(move |_, _| {
                    let _ = send.send(Cmd::Refresh);
                    Ok(())
                }));
                // Keep it: the event dies with the object.
                std::mem::forget(r);
            }
        }
        let mut net = Net::default();
        let mut last = None;
        let mut cmd = Cmd::Refresh;
        loop {
            let scan = matches!(cmd, Cmd::Scan | Cmd::BluetoothDone(_));
            match cmd {
                Cmd::WifiPower(on) => power(RadioKind::WiFi, on),
                Cmd::BluetoothPower(on) => power(RadioKind::Bluetooth, on),
                Cmd::Connect(ssid, pw) => {
                    net.failed = None;
                    if Wlan::open().is_some_and(|w| w.connect(&ssid, pw.as_deref())) {
                        later(&own, 1500, Cmd::Check(ssid, 10));
                    }
                    later(&own, 2000, Cmd::Scan);
                }
                Cmd::Check(ssid, left) => {
                    if let Some(w) = Wlan::open() {
                        let on = w.list().is_ok_and(|l| l.iter().any(|w| w.ssid == ssid && w.connected));
                        if on {
                            later(&own, 0, Cmd::Scan);
                        } else if left > 0 {
                            later(&own, 1500, Cmd::Check(ssid, left - 1));
                        } else {
                            // A wrong password must not stay, or nobody would be asked for the right one.
                            w.forget(&ssid);
                            net.failed = Some(ssid);
                            later(&own, 0, Cmd::Scan);
                        }
                    }
                }
                Cmd::Disconnect => unsafe {
                    if let Some(w) = Wlan::open() {
                        WlanDisconnect(w.handle, &w.interface, None);
                    }
                    later(&own, 800, Cmd::Scan);
                },
                Cmd::Forget(profile) => {
                    if let Some(w) = Wlan::open() {
                        w.forget(&profile);
                    }
                    later(&own, 400, Cmd::Scan);
                }
                Cmd::BluetoothToggle { id, mac, name, connect } => {
                    net.bt_busy = Some((id.clone(), connect));
                    net.bt_note = None;
                    let tx = own.clone();
                    std::thread::spawn(move || {
                        let count = bt_audio_ks(&mac, &name, connect);
                        let note = if count > 0 {
                            std::thread::sleep(Duration::from_millis(1800));
                            None
                        } else if connect {
                            // Non-audio Bluetooth device: try waking RFCOMM/GATT services via WinRT if supported.
                            let woke = BluetoothDevice::FromIdAsync(&HSTRING::from(&id))
                                .ok()
                                .and_then(|a| a.join().ok())
                                .and_then(|d| d.GetRfcommServicesWithCacheModeAsync(BluetoothCacheMode::Uncached).ok()?.join().ok())
                                .is_some_and(|r| r.Services().is_ok_and(|s| s.Size().unwrap_or(0) > 0))
                                || BluetoothLEDevice::FromIdAsync(&HSTRING::from(&id))
                                    .ok()
                                    .and_then(|a| a.join().ok())
                                    .and_then(|d| d.GetGattServicesWithCacheModeAsync(BluetoothCacheMode::Uncached).ok()?.join().ok())
                                    .is_some_and(|r| r.Services().is_ok_and(|s| s.Size().unwrap_or(0) > 0));
                            if woke {
                                std::thread::sleep(Duration::from_millis(800));
                                None
                            } else {
                                Some(format!("{name}: auto"))
                            }
                        } else {
                            Some(format!("{name}: disconnect"))
                        };
                        let _ = tx.send(Cmd::BluetoothDone(note));
                    });
                }
                Cmd::BluetoothRemove(id) => {
                    net.bt_busy = Some((id.clone(), false));
                    net.bt_note = None;
                    let tx = own.clone();
                    std::thread::spawn(move || {
                        let _ = DeviceInformation::CreateFromIdAsync(&HSTRING::from(&id))
                            .ok()
                            .and_then(|a| a.join().ok())
                            .and_then(|d| d.Pairing().ok()?.UnpairAsync().ok()?.join().ok());
                        std::thread::sleep(Duration::from_millis(400));
                        let _ = tx.send(Cmd::BluetoothDone(None));
                    });
                }
                Cmd::BluetoothDone(note) => {
                    net.bt_busy = None;
                    net.bt_note = note;
                }
                _ => {}
            }
            status(&mut net);
            let on = |k| radio(k).map(|r| r.State().is_ok_and(|s| s == RadioState::On));
            (net.wifi, net.bluetooth, net.airplane) = (on(RadioKind::WiFi), on(RadioKind::Bluetooth), airplane_mode());
            if scan {
                if let Some(w) = Wlan::open() {
                    unsafe { WlanScan(w.handle, &w.interface, None, None, None) };
                    match w.list() {
                        Ok(l) => (net.networks, net.blocked) = (l, false),
                        Err(e) => {
                            net.blocked = e == ERROR_ACCESS_DENIED.0;
                            net.networks = if net.blocked { w.saved_profiles(&net.name) } else { vec![] };
                        }
                    }
                }
                net.devices = if net.bluetooth == Some(true) { paired() } else { vec![] };
            }
            if last.as_ref() != Some(&net) {
                last = Some(net.clone());
                post(net.clone());
            }
            cmd = match rx.recv() {
                Ok(c) => c,
                Err(_) => break,
            };
        }
    });
    tx
}
fn later(tx: &Sender<Cmd>, ms: u64, c: Cmd) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(ms));
        let _ = tx.send(c);
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_cannot_break_the_profile() {
        let p = super::profile("a<b>&\"c", "p&<w");
        assert!(p.contains("<name>a&lt;b&gt;&amp;&quot;c</name>") && p.contains("<keyMaterial>p&amp;&lt;w</keyMaterial>"));
        let open = super::profile("open", "");
        assert!(!open.contains("sharedKey") && open.contains(">manual<") && p.contains(">auto<"));
    }
}
