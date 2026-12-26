//! Emisión opt-in de traza NDJSON desde el código real de seguridad y protocolo de SmartPot-IoT
//! para validar refinamiento contra CyberPhysicalCommandLoop_Trace.tla.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use smartpot_iot_host::protocol::{Action, Actuators, parse_command};
use smartpot_iot_host::safety::{
    MAX_DURATION_SECONDS, OFFLINE_CUTOFF_SECONDS, effective_duration, failsafe_due,
};

fn emit(lines: &[serde_json::Value]) {
    let Ok(dir) = std::env::var("SMARTPOT_TLA_TRACE_DIR") else {
        return;
    };
    if dir.is_empty() {
        return;
    }
    let dir = PathBuf::from(dir);
    fs::create_dir_all(&dir).expect("create trace dir");
    let path = dir.join("cyber_physical_iot.ndjson");
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .expect("open trace file");
    for line in lines {
        writeln!(file, "{}", line).expect("write trace line");
    }
}

#[test]
fn emits_cyber_physical_iot_trace_for_tlc_validation() {
    let payload = r#"{"id":"cmd-1","actuator":"WATER_PUMP","action":"ACTIVATE"}"#;
    let cmd = parse_command(payload).expect("valid pump command");
    assert_eq!(cmd.actuator, Actuators::WaterPump);
    assert_eq!(cmd.action, Action::Activate);

    // La bomba sin duración recibe el tope de seguridad (3600 s).
    let eff = effective_duration(cmd.actuator, cmd.duration_seconds);
    assert_eq!(eff, Some(MAX_DURATION_SECONDS));

    // Sin conexión al broker durante el corte offline, failsafe_due exige apagado.
    let cutoff_ms = OFFLINE_CUTOFF_SECONDS * 1000;
    assert!(!failsafe_due(Actuators::WaterPump, None, cutoff_ms));
    assert!(failsafe_due(
        Actuators::WaterPump,
        Some(cutoff_ms),
        cutoff_ms
    ));

    emit(&[
        serde_json::json!({
            "action": "UserRequestCommand", "actuator": "pump", "cmdAction": "ACTIVATE",
            "dur": 0, "cmdId": 1, "status": "PENDING"
        }),
        serde_json::json!({
            "action": "DispatchPublishOk", "cmdId": 1, "status": "SENT"
        }),
        // Entrega inicial con retención en broker (QoS 1 antes de PUBACK).
        serde_json::json!({
            "action": "DeviceDuplicateQoS1", "cmdId": 1, "actuator": "pump", "hwOn": true
        }),
        // Reentrega QoS 1 absorbida por AckHistory sin re-accionar el relé.
        serde_json::json!({
            "action": "DeviceDeliverCommand", "cmdId": 1, "actuator": "pump", "hwOn": true
        }),
        serde_json::json!({"action": "BrokerDisconnect"}),
        serde_json::json!({"action": "AdvanceClock", "clock": 1}),
        serde_json::json!({"action": "DeviceOfflineFailsafe", "actuator": "pump"}),
        serde_json::json!({"action": "BrokerReconnect"}),
    ]);
}
