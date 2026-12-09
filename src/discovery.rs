use std::net::IpAddr;
use std::thread;

use crate::stream::demux::{ParameterSets, VideoCodec};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use winit::event_loop::EventLoopProxy;

const PAIRING_SERVICE: &str = "_adb-tls-pairing._tcp.local.";
const CONNECT_SERVICE: &str = "_adb-tls-connect._tcp.local.";

#[derive(Debug, Clone)]
pub struct DeviceEndpoint {
    pub fullname: String,
    pub ip: IpAddr,
    pub port: u16,
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    PairingDetected(DeviceEndpoint),
    PairingCompleted {
        endpoint: DeviceEndpoint,
        device_id: String,
    },
    PairingFailed {
        endpoint: DeviceEndpoint,
        reason: String,
    },
    PairingServiceMismatch(DeviceEndpoint),
    ConnectDetected(DeviceEndpoint),
    PairingDiscoveryTimeout(IpAddr),
    FirstVideoFrame {
        width: u32,
        height: u32,
    },
    StreamEnded,
    DeviceClipboardChanged(String),
    ConnectFailed(String),
    VideoSessionDetected {
        width: u32,
        height: u32,
        codec: VideoCodec,
    },
    VideoConfig(ParameterSets),
    VideoFrame {
        pts_us: u64,
        data: Vec<u8>,
    },
    ReconnectRequested(DeviceEndpoint),
}

pub fn spawn_mdns_watchers(expected_service: String, proxy: EventLoopProxy<AppEvent>) {
    let mdns = ServiceDaemon::new().expect("failed to initialize mDNS daemon");

    let pairing_rx = mdns
        .browse(PAIRING_SERVICE)
        .expect("failed to browse pairing service");
    let connect_rx = mdns
        .browse(CONNECT_SERVICE)
        .expect("failed to browse connect service");

    let proxy_pair = proxy.clone();
    thread::spawn(move || {
        while let Ok(event) = pairing_rx.recv() {
            if let ServiceEvent::ServiceResolved(info) = event {
                let fullname = info.get_fullname().to_string();
                if let Some(ip) = pick_ipv4(&info) {
                    let endpoint = DeviceEndpoint {
                        fullname: fullname.clone(),
                        ip,
                        port: info.get_port(),
                    };
                    if pairing_instance_matches(&fullname, &expected_service) {
                        let _ = proxy_pair.send_event(AppEvent::PairingDetected(endpoint));
                    } else {
                        let _ = proxy_pair.send_event(AppEvent::PairingServiceMismatch(endpoint));
                    }
                }
            }
        }
    });

    thread::spawn(move || {
        let _keep_alive = mdns;
        while let Ok(event) = connect_rx.recv() {
            if let ServiceEvent::ServiceResolved(info) = event {
                if let Some(ip) = pick_ipv4(&info) {
                    let _ = proxy.send_event(AppEvent::ConnectDetected(DeviceEndpoint {
                        fullname: info.get_fullname().to_string(),
                        ip,
                        port: info.get_port(),
                    }));
                }
            }
        }
    });
}

fn pairing_instance_matches(fullname: &str, expected_service: &str) -> bool {
    let expected_fullname = format!("{expected_service}.{PAIRING_SERVICE}");
    fullname.eq_ignore_ascii_case(&expected_fullname)
}

pub fn connect_service_matches(fullname: &str, device_guid: &str) -> bool {
    let suffix = format!(".{CONNECT_SERVICE}");
    fullname
        .strip_suffix(&suffix)
        .is_some_and(|instance_name| instance_name == device_guid)
}

fn pick_ipv4(info: &mdns_sd::ServiceInfo) -> Option<IpAddr> {
    info.get_addresses()
        .iter()
        .find(|ip| ip.is_ipv4())
        .or_else(|| info.get_addresses().iter().next())
        .copied()
}

#[cfg(test)]
mod tests {
    use super::{connect_service_matches, pairing_instance_matches, CONNECT_SERVICE};

    #[test]
    fn pairing_service_requires_the_current_qr_instance() {
        assert!(pairing_instance_matches(
            "studio-abc1234567._adb-tls-pairing._tcp.local.",
            "studio-abc1234567"
        ));
        assert!(!pairing_instance_matches(
            "studio-other1234._adb-tls-pairing._tcp.local.",
            "studio-abc1234567"
        ));
    }

    #[test]
    fn saved_device_guid_matches_only_its_connect_instance() {
        let fullname = format!("device-guid-123.{CONNECT_SERVICE}");
        assert!(connect_service_matches(&fullname, "device-guid-123"));
        assert!(!connect_service_matches(&fullname, "another-device"));
    }
}
