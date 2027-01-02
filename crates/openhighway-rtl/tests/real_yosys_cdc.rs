//! The CDC audit tells real Gray codes from everything that only looks like one, in the sources and in all forms that
//! Yosys gives to the same design.

use openhighway_core::{CdcAuditRequest, CdcAuditResponse, ProjectManifest};
use openhighway_rtl::cdc_audit;
use openhighway_workspace::Workspace;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[path = "../../openhighway-executor/tests/signoff/yosys.rs"]
mod yosys;

/// Steps after `proc; flatten; opt_clean`, which is all that the flow does.
const FORMS: [(&str, &str); 5] = [
    ("word", ""),
    ("smaller", "opt -full; wreduce; opt_clean;"),
    ("gates", "simplemap; opt_clean;"),
    ("split", "simplemap; splitnets -ports; opt_clean;"),
    ("mapped", "techmap; opt;"),
];

/// A pointer that gets its value in `code`, and that goes to another clock bit by bit.
struct Pointer {
    about: &'static str,
    name: &'static str,
    code: &'static str,
    /// Whether the sources alone are enough to tell that it is a Gray code.
    is_clear: bool,
}

const fn pointer(about: &'static str, name: &'static str, code: &'static str) -> Pointer {
    Pointer {
        about,
        name,
        code,
        is_clear: true,
    }
}

const GRAY: [Pointer; 17] = [
    pointer(
        "the usual one",
        "wptr_encoded",
        "always_ff @(posedge clk_a) begin bin <= next; wptr_encoded <= next ^ (next >> 1); end",
    ),
    pointer(
        "with an enable and resets",
        "wptr_encoded",
        "always_ff @(posedge clk_a or negedge rst_n)
           if (!rst_n) begin bin <= '0; wptr_encoded <= '0; end
           else if (clear) begin bin <= '0; wptr_encoded <= '0; end
           else if (en) begin bin <= next; wptr_encoded <= (next >> 1) ^ next; end",
    ),
    pointer(
        "of the register before",
        "ptr",
        "always_ff @(posedge clk_a) begin bin <= next; ptr <= bin ^ (bin >> 1); end",
    ),
    pointer(
        "with a calculation inside",
        "ptr",
        "always_ff @(posedge clk_a) begin
           bin <= next; ptr <= (bin + {3'b0, en}) ^ ((bin + {3'b0, en}) >> 1);
         end",
    ),
    pointer(
        "with a concatenation instead of a shift",
        "ptr",
        "always_ff @(posedge clk_a) begin bin <= next; ptr <= {1'b0, next[3:1]} ^ next; end",
    ),
    pointer(
        "with the highest bit on its own",
        "ptr",
        "always_ff @(posedge clk_a) begin bin <= next; ptr <= {next[3], next[3:1] ^ next[2:0]}; end",
    ),
    pointer(
        "bit by bit",
        "ptr",
        "wire [3:0] code;
         assign code[0] = next[1] ^ next[0];
         assign code[1] = next[1] ^ next[2];
         assign code[2] = next[3] ^ next[2];
         assign code[3] = next[3];
         always_ff @(posedge clk_a) begin bin <= next; ptr <= code; end",
    ),
    pointer(
        "in parts",
        "ptr",
        "always_ff @(posedge clk_a) if (en) begin
           bin <= next; ptr[3] <= next[3]; ptr[2:0] <= next[3:1] ^ next[2:0];
         end",
    ),
    pointer(
        "of a function",
        "ptr",
        "function automatic logic [3:0] encode(input logic [3:0] value);
           encode = value ^ (value >> 1);
         endfunction
         always_ff @(posedge clk_a) begin bin <= next; ptr <= encode(next); end",
    ),
    pointer(
        "of an old function",
        "ptr",
        "function [3:0] encode; input [3:0] value; reg [3:0] half;
           begin half = value >> 1; encode = half ^ value; end
         endfunction
         always @(posedge clk_a) begin bin <= next; ptr <= encode(next); end",
    )
    .only_in_netlists(),
    pointer(
        "in a loop",
        "ptr",
        "logic [3:0] code;
         always_comb begin
           code[3] = next[3];
           for (int i = 0; i < 3; i++) code[i] = next[i] ^ next[i + 1];
         end
         always_ff @(posedge clk_a) begin bin <= next; ptr <= code; end",
    )
    .only_in_netlists(),
    pointer(
        "of a module",
        "ptr",
        "logic [3:0] code;
         encoder #(.WIDTH(4)) u_encoder (.value(next), .code(code));
         always_ff @(posedge clk_a) begin bin <= next; ptr <= code; end",
    ),
    pointer(
        "with a second register behind",
        "ptr",
        "logic [3:0] first;
         always_ff @(posedge clk_a) begin bin <= next; first <= next ^ (next >> 1); ptr <= first; end",
    ),
    pointer(
        "with two bits",
        "ptr",
        "logic [1:0] low, code;
         always_ff @(posedge clk_a) begin low <= low + 2'b1; code <= low ^ (low >> 1); end
         assign ptr = {2'b0, code};",
    ),
    pointer(
        "with all bits inverted",
        "ptr",
        "always_ff @(posedge clk_a) begin bin <= next; ptr <= next ~^ (next >> 1); end",
    ),
    pointer(
        "of two counters",
        "ptr",
        "logic [3:0] other;
         always_ff @(posedge clk_a) begin
           other <= other + {3'b0, din[0]}; bin <= next;
           if (clear) ptr <= bin ^ (bin >> 1); else ptr <= other ^ (other >> 1);
         end",
    ),
    pointer(
        "of a blocking assignment",
        "ptr",
        "always_ff @(posedge clk_a) begin
           bin = bin + {3'b0, en};
           ptr <= bin ^ (bin >> 1);
         end",
    ),
];

const OTHERS: [Pointer; 15] = [
    pointer(
        "a counter",
        "gray_ptr",
        "always_ff @(posedge clk_a) gray_ptr <= gray_ptr + {3'b0, en};",
    ),
    pointer(
        "a counter",
        "grey_cnt",
        "always_ff @(posedge clk_a or negedge rst_n)
           if (!rst_n) grey_cnt <= '0; else if (en) grey_cnt <= grey_cnt + 4'd1;",
    ),
    pointer(
        "the next value of a counter",
        "wptr_gray",
        "always_ff @(posedge clk_a) begin bin <= next; wptr_gray <= next; end",
    ),
    pointer(
        "a function that does nothing",
        "gray_ptr",
        "function automatic logic [3:0] bin2gray(input logic [3:0] value);
           bin2gray = value;
         endfunction
         always_ff @(posedge clk_a) begin bin <= next; gray_ptr <= bin2gray(next); end",
    ),
    pointer(
        "a shift by two",
        "gray_ptr",
        "always_ff @(posedge clk_a) begin bin <= next; gray_ptr <= next ^ (next >> 2); end",
    ),
    pointer(
        "a shift to the left",
        "gray_ptr",
        "always_ff @(posedge clk_a) begin bin <= next; gray_ptr <= next ^ (next << 1); end",
    ),
    pointer(
        "two numbers",
        "gray_ptr",
        "always_ff @(posedge clk_a) begin bin <= next; gray_ptr <= next ^ (bin >> 1); end",
    ),
    pointer(
        "an and",
        "gray_ptr",
        "always_ff @(posedge clk_a) begin bin <= next; gray_ptr <= next & (next >> 1); end",
    ),
    pointer(
        "the bits in reverse",
        "gray_ptr",
        "wire [3:0] back = {next[0], next[1], next[2], next[3]};
         always_ff @(posedge clk_a) begin bin <= next; gray_ptr <= {back[3], back[3:1] ^ back[2:0]}; end",
    ),
    pointer(
        "a Gray code only sometimes",
        "gray_ptr",
        "always_ff @(posedge clk_a) begin bin <= next; gray_ptr <= en ? next ^ (next >> 1) : next; end",
    ),
    pointer(
        "one bit of the number itself",
        "gray_ptr",
        "always_ff @(posedge clk_a) begin bin <= next; gray_ptr <= {next[3], next[3:2] ^ next[2:1], next[0]}; end",
    ),
    pointer(
        "a sum with a carry",
        "gray_ptr",
        "always_ff @(posedge clk_a) begin bin <= next; gray_ptr <= (bin + 1) ^ ((bin + 1) >> 1); end",
    ),
    pointer(
        "halves with enables of their own",
        "gray_ptr",
        "wire [3:0] code = next ^ (next >> 1);
         always_ff @(posedge clk_a) begin
           bin <= next;
           if (en) gray_ptr[1:0] <= code[1:0];
           if (clear) gray_ptr[3:2] <= code[3:2];
         end",
    ),
    pointer(
        "halves of two codes",
        "gray_ptr",
        "logic [3:0] other;
         always_ff @(posedge clk_a) begin
           bin <= next; other <= other + 4'd1;
           gray_ptr <= {bin[3], bin[3] ^ bin[2], other[2:1] ^ other[1:0]};
         end",
    ),
    pointer(
        "a counter of processes for each bit",
        "gray_ptr",
        "always_ff @(posedge clk_a) gray_ptr[0] <= next[0];
         always_ff @(posedge clk_a) gray_ptr[1] <= next[1];
         always_ff @(posedge clk_a) {bin, gray_ptr[3:2]} <= {next, next[3:2]};",
    ),
];

impl Pointer {
    const fn only_in_netlists(mut self) -> Self {
        self.is_clear = false;
        self
    }

    fn design(&self) -> String {
        let Self { name, code, .. } = self;
        let wire = match code.contains(&format!("assign {name}")) {
            true => "wire",
            false => "reg",
        };
        format!(
            "module encoder #(parameter WIDTH = 2) (input [WIDTH-1:0] value, output [WIDTH-1:0] code);
               assign code = (value >> 1) ^ value;
             endmodule
             module dut (input clk_a, clk_b, rst_n, en, clear, input [3:0] din, output reg [3:0] dout);
               reg [3:0] bin, sync;
               wire [3:0] next = bin + {{3'b0, en}};
               {wire} [3:0] {name};
               {code}
               always @(posedge clk_b) begin sync <= {name}; dout <= sync; end
             endmodule
             "
        )
    }
}

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let name = format!("openhighway-real-cdc-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(dir.join(".openhighway-work/p")).unwrap();
        fs::create_dir_all(dir.join("rtl")).unwrap();
        Self(dir)
    }

    fn audit(&self) -> CdcAuditResponse {
        let project: ProjectManifest = serde_json::from_value(json!({
            "id": "p", "name": "p", "domain": "digital", "pdk": "sky130hd", "backend_id": "orfs",
            "top_module": "dut", "source_files": ["rtl/dut.sv"], "target": { "kind": "local" },
            "config": {}, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        }))
        .unwrap();
        let workspace = Workspace::open(&self.0).unwrap();
        cdc_audit(&workspace, &CdcAuditRequest { project }).unwrap()
    }

    fn netlist(&self) -> PathBuf {
        self.0.join(".openhighway-work/p/dut.yosys.json")
    }

    fn synthesize(&self, steps: &str) {
        let script = format!(
            "read_verilog -sv rtl/dut.sv; hierarchy -check -top dut; proc; flatten; opt_clean; {steps} write_json {}",
            self.netlist().display()
        );
        let mut yosys = Command::new("yosys");
        let output = yosys.args(["-q", "-p", &script]).current_dir(&self.0);
        let output = output.output().unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn is_clean(audit: &CdcAuditResponse) -> bool {
    audit.passed && !audit.incomplete && audit.violations.is_empty()
}

fn has_loose_bits(audit: &CdcAuditResponse, pointer: &Pointer) -> bool {
    // Yosys may find out that the pointer and the number are the same register.
    let is_pointer = |signal: &str| signal.contains(pointer.name) || signal.contains("bin");
    let mut violations = audit.violations.iter();
    !audit.passed
        && violations.any(|v| v.rule_id == "cdc_unsync_multi_bit" && is_pointer(&v.signal))
}

#[test]
fn only_gray_codes_are_clean_in_the_sources() {
    let dir = Dir::new("sources");
    let audit = |pointer: &Pointer| {
        fs::write(dir.0.join("rtl/dut.sv"), pointer.design()).unwrap();
        let audit = dir.audit();
        assert_eq!(audit.engine, "rust_structural");
        audit
    };
    for pointer in &GRAY {
        let audit = audit(pointer);
        let about = (pointer.about, &audit.violations, &audit.warnings);
        assert_eq!(is_clean(&audit), pointer.is_clear, "{about:#?}");
        assert!(!audit.incomplete, "{about:#?}");
    }
    for pointer in &OTHERS {
        let audit = audit(pointer);
        let about = (pointer.about, &audit.violations, &audit.matrix);
        assert!(has_loose_bits(&audit, pointer), "{about:#?}");
    }
}

#[test]
fn real_yosys_netlists_show_the_same_gray_codes() {
    if !yosys::has_real_yosys() {
        return;
    }
    let mut problems = Vec::new();
    // Each form has a thread, because Yosys takes some time to start.
    std::thread::scope(|scope| {
        let check = |(form, steps): (&str, &str)| {
            let dir = Dir::new(form);
            let mut problems = Vec::new();
            let gray = GRAY.iter().map(|pointer| (pointer, true));
            for (pointer, is_gray) in gray.chain(OTHERS.iter().map(|pointer| (pointer, false))) {
                fs::write(dir.0.join("rtl/dut.sv"), pointer.design()).unwrap();
                dir.synthesize(steps);
                let audit = dir.audit();
                let is_right = audit.engine == "yosys_netlist"
                    && match is_gray {
                        true => is_clean(&audit),
                        false => has_loose_bits(&audit, pointer),
                    };
                if !is_right {
                    let found = (audit.engine, audit.violations, audit.warnings);
                    problems.push(format!("{form}: {}: {found:#?}", pointer.about));
                }
            }
            problems
        };
        let threads = FORMS.map(|form| scope.spawn(move || check(form)));
        for thread in threads {
            problems.extend(thread.join().unwrap());
        }
    });
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
