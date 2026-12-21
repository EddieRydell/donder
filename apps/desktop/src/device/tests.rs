use super::*;

const ID: &str = "aabbccddeeff";
#[test]
fn fresh_advertisements_preserve_clock_and_connection_diagnostics() {
    let mut discovery = Discovery::default();
    let advertise = || Some(advertisement("lamp", 1, donder_machine::FORMAT));
    discovery.update("lamp", advertise());
    for payload in [
        r#"{"state":"connecting"}"#,
        r#"{"state":"connected","clockUncertaintyMicros":12}"#,
        r#"{"state":"failed","error":"interrupted"}"#,
    ] {
        discovery.devices.get_mut(ID).unwrap().status.connection =
            serde_json::from_str(payload).unwrap();
        assert!(!discovery.update("lamp", advertise()));
        assert_eq!(
            serde_json::to_string(&discovery.snapshot()[0].connection).unwrap(),
            payload
        )
    }
    assert!(discovery.update(
        "lamp",
        Some(advertisement("lamp", 2, donder_machine::FORMAT))
    ));
    assert_eq!(discovery.snapshot()[0].connection, Connection::Disconnected);
}
fn advertisement(service: &str, ip: u8, format: u32) -> Device {
    let format = format.to_string();
    Device::resolve(
        service,
        SocketAddrV4::new([192, 168, 1, ip].into(), 80),
        |key| match key {
            "id" => Some(ID),
            "name" => Some("Lights"),
            "network" => Some("station"),
            "format" => Some(&format),
            _ => None,
        },
    )
    .unwrap()
}
#[test]
fn views_and_live_output_share_one_watch() {
    let mut devices = Discovery::default();
    assert!(!devices.tick(false));
    devices.error = Some("Interface unavailable".into());
    assert!(devices.tick(false));
    assert!(devices.error().is_none());
    assert!(devices.browser.is_none());
    devices.watch(true);
    devices.watch(true);
    devices.watch(false);
    assert!(devices.needed(false));
    devices.watch(false);
    assert!(!devices.needed(false));
    assert!(devices.needed(true));
    assert!(devices.browser.is_none());
}
#[test]
fn mismatch_remains_visible_but_cannot_receive_settings() {
    let mut d = Discovery::default();
    d.update(
        "lamp",
        Some(advertisement("lamp", 1, donder_machine::FORMAT + 1)),
    );
    let snapshot = d.snapshot();
    assert_eq!(snapshot[0].network, DeviceNetwork::Station);
    assert!(!snapshot[0].firmware_current);
    assert!(d.endpoint(ID).is_err());
    assert!(d.tick(false));
    assert!(d.snapshot().is_empty());
}
#[test]
fn rediscovered_device_ignores_stale_removals_and_replies() {
    let mut d = Discovery::default();
    let publish = |d: &mut Discovery, service: &str, ip| {
        d.update(
            service,
            Some(advertisement(service, ip, donder_machine::FORMAT)),
        )
    };
    assert!(publish(&mut d, "lamp", 1));
    assert!(!publish(&mut d, "lamp", 1));
    let old = d.endpoint(ID).unwrap();
    assert!(publish(&mut d, "other", 2));
    assert!(!d.update("lamp", None));
    Setting::Name("previous".into()).apply(&mut d, ID, old);
    assert_eq!(d.snapshot()[0].name, "Lights");
    let address = d.endpoint(ID).unwrap();
    Setting::Name("current".into()).apply(&mut d, ID, address);
    assert_eq!(d.snapshot()[0].name, "current");
    Setting::Network(None).apply(&mut d, ID, address);
    assert!(d.snapshot().is_empty());
}
#[test]
fn configuration_body_matches_the_selected_action() {
    let (path, body) = Setting::Name("roof".into()).body().unwrap();
    assert_eq!(path, wire::NAME_PATH);
    assert_eq!(body, b"roof");
    assert!(Setting::Name("".into()).body().is_err());
    assert_eq!(
        Setting::Network(None).body().unwrap(),
        (wire::NETWORK_PATH, vec![])
    );
    let (path, body) = Setting::Network(Some(NetworkRequest {
        ssid: "show".into(),
        password: "password".into(),
    }))
    .body()
    .unwrap();
    assert_eq!(path, wire::NETWORK_PATH);
    let request: NetworkRequest = serde_json::from_slice(&body).unwrap();
    assert_eq!(request.ssid, "show");
    assert_eq!(request.password, "password");
}
