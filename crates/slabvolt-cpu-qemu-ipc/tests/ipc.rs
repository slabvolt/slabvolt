//! Integration tests for the out-of-process QEMU sidecar IPC protocol.

use std::path::Path;
use std::process::Command;

use slabvolt_core::SimTime;
use slabvolt_cpu_qemu_ipc::{
    HostMsg, IpcError, PROTOCOL_VERSION, PinState, ProcessTransport, QemuLaunchConfig, SidecarClient, SidecarEvent,
    SidecarMsg, VirtualClock, decode_host_msg, decode_sidecar_msg, encode_host_msg, encode_sidecar_msg,
    find_qemu_binary_with, qemu_ns_to_sim_time, sim_time_to_qemu_ns,
};

#[test]
fn protocol_round_trips_host_and_sidecar_messages() {
    let host_msgs = [
        HostMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            chip: "esp32".into(),
            flash_image: Some("/tmp/app.bin".into()),
        },
        HostMsg::Step { until_ps: 500_000_000 },
        HostMsg::SetPinInput {
            pin: 4,
            level: true,
            at_ps: 12_345_000,
        },
        HostMsg::UartRx {
            uart: 0,
            bytes: b"AT\r\n".to_vec(),
            at_ps: 20_000_000,
        },
        HostMsg::Reset,
        HostMsg::Shutdown,
    ];
    for msg in &host_msgs {
        let line = encode_host_msg(msg);
        assert!(!line.contains('\n'), "wire frame must be single-line: {line}");
        let decoded = decode_host_msg(&line).expect("decode host msg");
        assert_eq!(&decoded, msg);
    }

    let sidecar_msgs = [
        SidecarMsg::HelloAck {
            protocol_version: PROTOCOL_VERSION,
            chip: "esp32".into(),
            tick_ps: 1_000,
        },
        SidecarMsg::StepResult {
            at_ps: 250_000_000,
            events: vec![
                SidecarEvent::PinOut {
                    at_ps: 100_000_000,
                    pin: 2,
                    state: PinState {
                        level: Some(true),
                        strength: 2,
                        pull_up: false,
                        pull_down: false,
                    },
                },
                SidecarEvent::UartTx {
                    at_ps: 150_000_000,
                    uart: 0,
                    bytes: b"hello \"esp32\"\n".to_vec(),
                },
                SidecarEvent::PeripheralWrite {
                    at_ps: 200_000_000,
                    addr: 0x3FF4_4004,
                    value: 0x0000_0004,
                },
            ],
            halted: false,
        },
        SidecarMsg::Ack,
        SidecarMsg::Error {
            message: "bad command".into(),
        },
    ];
    for msg in &sidecar_msgs {
        let line = encode_sidecar_msg(msg);
        assert!(!line.contains('\n'), "wire frame must be single-line: {line}");
        let decoded = decode_sidecar_msg(&line).expect("decode sidecar msg");
        assert_eq!(&decoded, msg);
    }
}

#[test]
fn virtual_clock_maps_sim_time_and_rejects_backwards_jumps() {
    assert_eq!(sim_time_to_qemu_ns(SimTime::from_us(250)), 250_000);
    assert_eq!(qemu_ns_to_sim_time(250_000), SimTime::from_us(250));
    assert_eq!(sim_time_to_qemu_ns(SimTime(1_500)), 1);

    let mut clk = VirtualClock::new(1_000);
    assert_eq!(clk.now(), SimTime::ZERO);
    clk.advance_to(SimTime::from_us(100)).unwrap();
    assert_eq!(clk.now(), SimTime::from_us(100));
    let err = clk.advance_to(SimTime::from_us(50)).unwrap_err();
    assert!(matches!(err, IpcError::Protocol(_)));
}

#[test]
fn missing_qemu_binary_reports_clear_actionable_error() {
    let err =
        find_qemu_binary_with(Some(Path::new("/nonexistent/slabvolt/qemu-system-xtensa")), None, None).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("qemu-system-xtensa"),
        "error should name qemu-system-xtensa: {msg}"
    );
    assert!(
        msg.contains("SLABVOLT_QEMU_XTENSA"),
        "error should name SLABVOLT_QEMU_XTENSA: {msg}"
    );
}

#[test]
fn qemu_launch_config_builds_esp32_icount_args() {
    let cfg = QemuLaunchConfig::new(Path::new("/opt/qemu/qemu-system-xtensa"))
        .with_flash_image(Path::new("/tmp/esp32-flash.bin"))
        .with_icount_shift(1);
    let args = cfg.args();
    assert!(args.windows(2).any(|w| w == ["-M", "esp32"]));
    assert!(args.iter().any(|a| a == "-nographic"));
    assert!(args.iter().any(|a| a.starts_with("shift=1")));
    assert!(args.iter().any(|a| a.contains("/tmp/esp32-flash.bin")));
}

#[test]
fn out_of_process_loopback_sidecar_steps_exchanges_events_and_stops_cleanly() {
    let bin = Path::new(env!("CARGO_BIN_EXE_slabvolt-qemu-loopback"));
    let mut cmd = Command::new(bin);
    cmd.args(["--mode", "blinky", "--pin", "2", "--period-us", "500"]);

    let transport = ProcessTransport::spawn(cmd).expect("spawn loopback sidecar");
    let mut client = SidecarClient::connect(transport, "esp32", None).expect("handshake");
    assert_eq!(client.handshake().chip, "esp32");
    assert_eq!(client.handshake().protocol_version, PROTOCOL_VERSION);

    let r1 = client.step_until(SimTime::from_us(600)).expect("step 1");
    assert_eq!(r1.at, SimTime::from_us(600));
    assert!(!r1.halted);

    let pin_events: Vec<_> = r1
        .events
        .iter()
        .filter_map(|e| match e {
            SidecarEvent::PinOut { at_ps, pin, state } => Some((*at_ps, *pin, state.level)),
            _ => None,
        })
        .collect();
    assert!(
        pin_events.len() >= 2,
        "expected at least rising + falling edge in 600 us: {pin_events:?}"
    );
    assert_eq!(pin_events[0].1, 2);

    // Send a pin input and verify no error.
    client
        .set_pin_input(4, true, SimTime::from_us(600))
        .expect("set pin input");

    // Clean stop should exit without error.
    client.stop().expect("clean stop");
}

#[test]
fn dropping_client_terminates_child_process_without_leaking() {
    let bin = Path::new(env!("CARGO_BIN_EXE_slabvolt-qemu-loopback"));
    let mut cmd = Command::new(bin);
    cmd.args(["--mode", "blinky", "--pin", "2", "--period-us", "500"]);

    let transport = ProcessTransport::spawn(cmd).expect("spawn loopback sidecar");
    let mut client = SidecarClient::connect(transport, "esp32", None).expect("handshake");
    let _ = client.step_until(SimTime::from_us(100)).expect("step");
    // Drop without calling stop() — must cleanly shut down and reap child.
    drop(client);
}
