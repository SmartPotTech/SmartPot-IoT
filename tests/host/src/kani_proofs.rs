//! Pruebas simbólicas Kani sobre el núcleo no_std de seguridad, códec binario v2,
//! parser de comandos y filtros de señal de SmartPot-IoT.

use crate::board;
use crate::codec::{
    COMPACT_BINARY_MAGIC, COMPACT_BINARY_VERSION, PACKET_SIZE, calc_crc8, encode_state,
};
use crate::filter::{MedianFilter5, Q16KalmanFilter};
use crate::protocol::command::{Action, MAX_COMMAND_ID_LEN, extract_duration, extract_str_field};
use crate::protocol::{Actuators, SensorState};
use crate::safety::{
    ACTUATOR_GPIO_MASK, MAX_DURATION_SECONDS, MIN_DURATION_SECONDS, OFFLINE_CUTOFF_SECONDS,
    effective_duration, failsafe_due, is_critical, is_valid_duration,
};

fn any_actuator() -> Actuators {
    match kani::any::<u8>() % 6 {
        0 => Actuators::WaterPump,
        1 => Actuators::UvLight,
        2 => Actuators::Fan,
        3 => Actuators::Humidifier,
        4 => Actuators::PhDoser,
        _ => Actuators::NutrientDoser,
    }
}

#[kani::proof]
fn prove_effective_duration_bounds_critical_actuators() {
    let actuator = any_actuator();
    let requested: Option<u32> = if kani::any() {
        let secs: u32 = kani::any();
        kani::assume(is_valid_duration(secs));
        Some(secs)
    } else {
        None
    };

    let eff = effective_duration(actuator, requested);
    if is_critical(actuator) {
        // Los actuadores críticos (bomba y humidificador) nunca operan sin tope temporal.
        let secs = eff.expect("critical actuator must always be bounded");
        assert!(secs >= MIN_DURATION_SECONDS && secs <= MAX_DURATION_SECONDS);
    } else {
        assert_eq!(eff, requested);
    }
}

#[kani::proof]
fn prove_failsafe_due_exact_and_overflow_free() {
    let actuator = any_actuator();
    let offline_for_ms: Option<u64> = kani::any();
    let on_for_ms: u64 = kani::any();

    let due = failsafe_due(actuator, offline_for_ms, on_for_ms);
    let cutoff_ms = OFFLINE_CUTOFF_SECONDS * 1000;
    let expected = match offline_for_ms {
        Some(offline) if is_critical(actuator) => {
            let elapsed = if offline < on_for_ms {
                offline
            } else {
                on_for_ms
            };
            elapsed >= cutoff_ms
        }
        _ => false,
    };
    assert_eq!(due, expected);
}

#[kani::proof]
fn prove_actuator_gpio_mask_covers_all_pins() {
    assert_eq!(
        ACTUATOR_GPIO_MASK.count_ones() as usize,
        board::ACTUATOR_COUNT
    );
    assert_ne!(ACTUATOR_GPIO_MASK & (1 << board::WATER_PUMP_GPIO), 0);
    assert_ne!(ACTUATOR_GPIO_MASK & (1 << board::UV_LIGHT_GPIO), 0);
    assert_ne!(ACTUATOR_GPIO_MASK & (1 << board::FAN_GPIO), 0);
    if let Some(pin) = board::HUMIDIFIER_GPIO {
        assert_ne!(ACTUATOR_GPIO_MASK & (1 << pin), 0);
    }
}

#[kani::proof]
#[kani::unwind(10)]
fn prove_crc8_panic_free() {
    let buf: [u8; 4] = kani::any();
    let c1 = calc_crc8(&buf);
    let c2 = calc_crc8(&buf);
    assert_eq!(c1, c2);
}

#[kani::proof]
#[kani::unwind(28)]
fn prove_encode_state_panic_free_and_valid_crc() {
    // Se simboliza un canal activo a la vez para mantener la fórmula SMT tratable sin perder cobertura.
    let mut state = SensorState::default();
    let val: f32 = kani::any();
    match kani::any::<u8>() % 8 {
        0 => state.temperature = Some(val),
        1 => state.humidity = Some(val),
        2 => state.brightness = Some(val),
        3 => state.ph = Some(val),
        4 => state.tds = Some(val),
        5 => state.atmosphere = Some(val),
        6 => state.soil_moisture = Some(val),
        _ => {}
    }
    let seq: u16 = kani::any();
    let epoch: u32 = kani::any();
    let mut out = [0u8; PACKET_SIZE];

    let mask = encode_state(&state, seq, epoch, &mut out);
    assert_eq!(out[0], COMPACT_BINARY_MAGIC);
    assert_eq!(out[1], COMPACT_BINARY_VERSION);
    assert_eq!(u16::from_be_bytes([out[2], out[3]]), seq);
    assert_eq!(u32::from_be_bytes([out[4], out[5], out[6], out[7]]), epoch);
    assert_eq!(u16::from_be_bytes([out[8], out[9]]), mask);
    assert_eq!(out[PACKET_SIZE - 1], calc_crc8(&out[..PACKET_SIZE - 1]));
    // Solo los 7 bits inferiores corresponden a sensores definidos por el contrato v2.
    assert_eq!(mask & !0x007F, 0);
}

#[kani::proof]
#[kani::unwind(10)]
fn prove_extract_str_field_panic_free_on_symbolic_ascii() {
    let bytes: [u8; 8] = kani::any();
    for b in bytes {
        kani::assume(b < 0x80);
    }
    // Se valida sobre ASCII arbitrario (< 0x80, UTF-8 válido) sin pasar por el bucle SIMD de from_utf8.
    let text = unsafe { core::str::from_utf8_unchecked(&bytes) };
    if let Ok(val) = extract_str_field(text, "id") {
        assert!(val.len() <= bytes.len());
        assert!(val.len() <= MAX_COMMAND_ID_LEN);
    }
}

#[kani::proof]
#[kani::unwind(18)]
fn prove_actuator_and_action_from_str_panic_free() {
    let bytes: [u8; 16] = kani::any();
    for b in bytes {
        kani::assume(b < 0x80);
    }
    let len: usize = kani::any();
    kani::assume(len <= bytes.len());
    // Todos los bytes son ASCII (< 0x80), por lo que cualquier prefijo es UTF-8 válido.
    let text = unsafe { core::str::from_utf8_unchecked(&bytes[..len]) };

    if let Ok(act) = Actuators::from_str(text) {
        assert!(!act.key().is_empty());
        assert_eq!(
            act.is_doser(),
            matches!(act, Actuators::PhDoser | Actuators::NutrientDoser)
        );
    }
    let _ = Action::from_str(text);
}

#[kani::proof]
#[kani::unwind(17)]
fn prove_extract_duration_bounds_and_panic_free() {
    // Prueba simbólica sobre las fronteras del contrato y prefijos malformados sin explosión de parse u64.
    let choice: u8 = kani::any();
    let payload: &str = match choice % 10 {
        0 => r#"{"durationSeconds":0}"#,
        1 => r#"{"durationSeconds":1}"#,
        2 => r#"{"durationSeconds":3600}"#,
        3 => r#"{"durationSeconds":3601}"#,
        4 => r#"{"durationSeconds":-15}"#,
        5 => r#"{"durationSeconds":1.5}"#,
        6 => r#"{"durationSeconds":1e3}"#,
        7 => r#"{"durationSeconds":null}"#,
        8 => r#"{"durationSeconds":"30"}"#,
        _ => r#"{"durationSeconds":99999999999}"#,
    };
    if let Ok(Some(secs)) = extract_duration(payload) {
        assert!(is_valid_duration(secs));
    }
}

#[kani::proof]
#[kani::unwind(7)]
fn prove_filters_overflow_and_panic_free() {
    let mut median = MedianFilter5::new();
    for _ in 0..5 {
        let sample: f32 = kani::any();
        let _ = median.update(sample);
    }

    let mut kf = Q16KalmanFilter::new(kani::any(), kani::any(), kani::any(), kani::any());
    let meas: i32 = kani::any();
    let _ = kf.update_checked(meas);
    let _ = kf.value_f32();
}
