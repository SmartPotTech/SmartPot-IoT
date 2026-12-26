//! Pruebas basadas en propiedades (`proptest`) para el núcleo de seguridad, códec binario v2,
//! parser de comandos y filtros de señal de SmartPot-IoT.

use proptest::prelude::*;
use smartpot_iot_host::codec::{
    COMPACT_BINARY_MAGIC, COMPACT_BINARY_VERSION, PACKET_SIZE, calc_crc8, encode_state,
};
use smartpot_iot_host::filter::{FloatKalmanFilter, MedianFilter5, Q16KalmanFilter, SensorCascade};
use smartpot_iot_host::protocol::command::extract_duration;
use smartpot_iot_host::protocol::{Actuators, SensorState, parse_command};
use smartpot_iot_host::safety::{
    MAX_DURATION_SECONDS, MIN_DURATION_SECONDS, OFFLINE_CUTOFF_SECONDS, effective_duration,
    failsafe_due, is_critical, is_valid_duration,
};

fn arb_actuator() -> impl Strategy<Value = Actuators> {
    prop_oneof![
        Just(Actuators::WaterPump),
        Just(Actuators::UvLight),
        Just(Actuators::Fan),
        Just(Actuators::Humidifier),
        Just(Actuators::PhDoser),
        Just(Actuators::NutrientDoser),
    ]
}

fn arb_any_f32() -> impl Strategy<Value = Option<f32>> {
    prop_oneof![
        Just(None),
        Just(Some(f32::NAN)),
        Just(Some(f32::INFINITY)),
        Just(Some(f32::NEG_INFINITY)),
        (-100_000.0f32..300_000.0f32).prop_map(Some),
    ]
}

proptest! {
    #[test]
    fn critical_actuators_always_have_bounded_effective_duration(
        actuator in arb_actuator(),
        req in prop::option::of(MIN_DURATION_SECONDS..=MAX_DURATION_SECONDS),
    ) {
        let eff = effective_duration(actuator, req);
        if is_critical(actuator) {
            let secs = eff.expect("critical actuator must never run unbounded");
            prop_assert!((MIN_DURATION_SECONDS..=MAX_DURATION_SECONDS).contains(&secs));
        } else {
            prop_assert_eq!(eff, req);
        }
    }

    #[test]
    fn failsafe_due_matches_spec_without_overflow(
        actuator in arb_actuator(),
        offline_ms in prop::option::of(any::<u64>()),
        on_ms in any::<u64>(),
    ) {
        let cutoff_ms = OFFLINE_CUTOFF_SECONDS * 1000;
        let expected = match offline_ms {
            Some(off) if is_critical(actuator) => off.min(on_ms) >= cutoff_ms,
            _ => false,
        };
        prop_assert_eq!(failsafe_due(actuator, offline_ms, on_ms), expected);
    }

    #[test]
    fn compact_v2_codec_never_panics_and_preserves_roundtrip(
        temperature in arb_any_f32(),
        humidity in arb_any_f32(),
        brightness in arb_any_f32(),
        ph in arb_any_f32(),
        tds in arb_any_f32(),
        atmosphere in arb_any_f32(),
        soil_moisture in arb_any_f32(),
        seq in any::<u16>(),
        epoch in any::<u32>(),
    ) {
        let state = SensorState {
            temperature,
            humidity,
            brightness,
            ph,
            tds,
            atmosphere,
            soil_moisture,
        };
        let mut pkt = [0u8; PACKET_SIZE];
        let mask = encode_state(&state, seq, epoch, &mut pkt);

        prop_assert_eq!(pkt[0], COMPACT_BINARY_MAGIC);
        prop_assert_eq!(pkt[1], COMPACT_BINARY_VERSION);
        prop_assert_eq!(u16::from_be_bytes([pkt[2], pkt[3]]), seq);
        prop_assert_eq!(u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]), epoch);
        prop_assert_eq!(u16::from_be_bytes([pkt[8], pkt[9]]), mask);
        prop_assert_eq!(pkt[PACKET_SIZE - 1], calc_crc8(&pkt[..PACKET_SIZE - 1]));

        // Decodificación inversa: todo campo con bit en 1 cae exactamente en el rango de la API.
        if mask & (1 << 0) != 0 {
            let t = i16::from_be_bytes([pkt[10], pkt[11]]) as f32 / 100.0;
            prop_assert!((-20.0..=60.0).contains(&t));
        } else {
            prop_assert_eq!(&pkt[10..12], &[0, 0]);
        }
        if mask & (1 << 3) != 0 {
            let ph_val = u16::from_be_bytes([pkt[18], pkt[19]]) as f32 / 100.0;
            prop_assert!((0.0..=14.0).contains(&ph_val));
        } else {
            prop_assert_eq!(&pkt[18..20], &[0, 0]);
        }
    }

    #[test]
    fn command_parser_is_panic_free_on_arbitrary_payloads(payload in ".*") {
        if let Ok(Some(secs)) = extract_duration(&payload) {
            prop_assert!(is_valid_duration(secs));
        }
        if let Ok(cmd) = parse_command(&payload) {
            prop_assert!(!cmd.id.trim().is_empty());
            prop_assert!(cmd.id.len() <= 36);
            if let Some(secs) = cmd.duration_seconds {
                prop_assert!(is_valid_duration(secs));
            }
        }
    }

    #[test]
    fn filters_never_panic_over_extreme_ranges(
        samples in prop::collection::vec(
            prop_oneof![
                -100_000.0f32..100_000.0f32,
                Just(f32::NAN),
                Just(f32::INFINITY),
                Just(f32::NEG_INFINITY),
            ],
            1..20,
        ),
        q16_inputs in prop::collection::vec(any::<i32>(), 1..15),
    ) {
        let mut median = MedianFilter5::new();
        let mut float_kf = FloatKalmanFilter::new(20.0, 1.0, 0.01, 0.1);
        let mut cascade = SensorCascade::with_scale(0.01, 0.1, 10.0);
        for s in samples {
            let _ = median.update(s);
            let est = float_kf.update(s);
            // Un filtro float sembrado con 20.0 nunca debe propagar NaN.
            prop_assert!(est.is_finite());
            let _ = cascade.update(s);
        }

        let mut q16 = Q16KalmanFilter::from_f32(20.0, 1.0, 0.01, 0.1);
        for m in q16_inputs {
            let _ = q16.update(m);
        }
        prop_assert!(q16.value_f32().is_finite());
    }
}
