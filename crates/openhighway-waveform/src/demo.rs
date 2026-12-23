//! Built-in mixed-signal waveform for trying out the viewer without a simulator.

use openhighway_core::{SignalKind, WaveformDomain, WaveformSignalInfo};
use std::fmt::Write;
use std::sync::Arc;

use crate::columns::{Column, Samples};

const HALF_PERIOD_NS: u64 = 5;
const END_NS: u64 = 4000;
const RESET_NS: u64 = 42;

/// An 8-bit counter in its testbench. It counts up and wraps around once.
pub(crate) fn digital() -> String {
    let mut vcd = String::from(
        "$timescale 1ns $end\n\
         $scope module tb $end\n\
         $var reg 1 ! clk $end\n\
         $var reg 1 \" rst_n $end\n\
         $scope module dut $end\n\
         $var reg 8 # count [7:0] $end\n\
         $var wire 1 $ valid $end\n\
         $upscope $end\n\
         $upscope $end\n\
         $enddefinitions $end\n\
         #0\n0!\n0\"\nbxxxxxxxx #\nx$\n",
    );
    let (mut count, mut cycle) = (0u8, 0u64);
    for time in 1..=END_NS {
        let edge = time.is_multiple_of(HALF_PERIOD_NS);
        if !edge && time != RESET_NS {
            continue;
        }
        let _ = writeln!(vcd, "#{time}");
        if time == RESET_NS {
            vcd += "1\"\n";
            continue;
        }
        let rising = time % (2 * HALF_PERIOD_NS) == HALF_PERIOD_NS;
        let _ = writeln!(vcd, "{}!", u8::from(rising));
        if !rising {
            continue;
        }
        if time > RESET_NS {
            count = count.wrapping_add(1);
            cycle += 1;
        }
        let _ = writeln!(vcd, "b{count:b} #");
        // One transfer in every four cycles.
        let _ = writeln!(vcd, "{}$", u8::from(cycle % 4 == 1));
    }
    vcd
}

/// A pulse train and what an RC low-pass filter makes of it, with a short glitch. In nanoseconds.
pub(crate) fn analog() -> Vec<Column> {
    const STEP_NS: f64 = 0.25;
    const TIME_CONSTANT_NS: f64 = 90.0;
    let count = (END_NS as f64 / STEP_NS) as usize + 1;
    let (mut x, mut input, mut output) = (vec![], vec![], vec![]);
    let mut filtered = 0.0;
    for i in 0..count {
        let time = i as f64 * STEP_NS;
        let phase = time % 800.0;
        let rise = ((phase - 100.0) / 4.0).clamp(0.0, 1.0);
        let fall = ((phase - 500.0) / 4.0).clamp(0.0, 1.0);
        let glitch = if (2650.0..2651.0).contains(&time) {
            0.6
        } else {
            0.0
        };
        let level = 1.8 * (rise - fall) + glitch;
        filtered += (level - filtered) * (STEP_NS / TIME_CONSTANT_NS);
        x.push(time);
        input.push(level);
        output.push(filtered);
    }
    let x = Arc::new(x);
    let column = |name: &str, y| Column {
        info: WaveformSignalInfo {
            id: format!("tran1.{name}"),
            scope: "tran1".into(),
            name: name.into(),
            bit_width: 1,
            kind: SignalKind::Voltage,
            domain: WaveformDomain::Analog,
            unit: Some("V".into()),
        },
        x: Arc::clone(&x),
        y: Samples::Real(Arc::new(y)),
    };
    vec![column("v(in)", input), column("v(out)", output)]
}
