# Merges the coverage of tests. Arguments: the file for the result, and those of the tests.

merged=$1; shift
has verilator_coverage || exit 93
verilator_coverage --write "$merged" "$@"
