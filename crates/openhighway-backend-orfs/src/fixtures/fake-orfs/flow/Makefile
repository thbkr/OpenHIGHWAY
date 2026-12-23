# Minimal stand-in for the ORFS makefile: same variables, goals and output layout, no EDA tools.
include $(DESIGN_CONFIG)

LAYOUT  = $(PLATFORM)/$(DESIGN_NAME)/base
REPORTS = $(WORK_HOME)/reports/$(LAYOUT)
RESULTS = $(WORK_HOME)/results/$(LAYOUT)
SAMPLES = $(FLOW_HOME)/../..
RESULTS_DIR  = $(RESULTS)
OPENROAD_CMD = sh -c 'test -f "$$ODB_FILE" && test -f "$$0" && cp $(SAMPLES)/6_finish.rpt $(REPORTS)/$$OPENHIGHWAY_REPORT'

DATABASE_synth     = 1_synth
DATABASE_floorplan = 2_floorplan
DATABASE_place     = 3_place
DATABASE_cts       = 4_cts

.PHONY: synth floorplan place cts route finish clean_all clean_metadata metadata-generate
synth floorplan place cts:
	@test -f $(SDC_FILE) && test -f $(VERILOG_FILES)
	@echo "ran $@ util=$(CORE_UTILIZATION)" | tee -a $(WORK_HOME)/history
	@mkdir -p $(RESULTS) && echo "$@ database" > $(RESULTS)/$(DATABASE_$@).odb
route: cts
	@mkdir -p $(REPORTS) && cp $(SAMPLES)/5_route_drc.rpt $(REPORTS)
finish: route
	@mkdir -p $(RESULTS) && cp $(SAMPLES)/6_final.def $(RESULTS)
	@cp $(SAMPLES)/6_finish.rpt $(REPORTS)
	@echo layout > $(RESULTS)/6_final.gds
	@echo "final database" > $(RESULTS)/6_final.odb
clean_all:
	@echo clean_all >> $(WORK_HOME)/history
clean_metadata:
	@rm -f $(REPORTS)/metadata.json
metadata-generate:
	@mkdir -p $(REPORTS) && cp $(SAMPLES)/metadata.json $(REPORTS)
