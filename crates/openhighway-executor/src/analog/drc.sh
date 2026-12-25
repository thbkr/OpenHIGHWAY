# Checks the design rules of a layout with Magic.

cat > drc.tcl <<'END'
source layout.tcl
drc euclidean on
drc style drc(full)
select top cell
# Magic marks what is too narrow at the top or the right edge outside of the cell, and only lists the rules
# of what is in the box.
box grow center 10um
drc check
drc catchup
set scale [cif scale out]
set count 0
# The same format as in LibreLane.
set line "----------------------------------------"
set report [open report w]
puts $report $cell
puts $report $line
foreach {rule boxes} [drc listall why] {
  puts $report $rule
  puts $report $line
  foreach box $boxes {
    set shown {}
    foreach value $box { append shown [format " %.3fum" [expr {$scale * $value}]] }
    puts $report $shown
    incr count
  }
  puts $report $line
}
puts $report "\[INFO\] COUNT: $count"
puts $report "\[INFO\] MARKED: [drc listall count total]"
close $report
quit -noprompt
END

say "step:Checking design rules with Magic ($PDK)..."
run_layout drc.tcl
grep -q 'COUNT:' report 2>/dev/null || exit 96
publish report drc.rpt
exit 0
