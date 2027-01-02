# Minimal stand-in for the ORFS makefile: same variables, goals and output layout, no EDA tools.
include $(DESIGN_CONFIG)

LAYOUT  = $(PLATFORM)/$(DESIGN_NAME)/base
REPORTS = $(WORK_HOME)/reports/$(LAYOUT)
RESULTS = $(WORK_HOME)/results/$(LAYOUT)
SAMPLES = $(FLOW_HOME)/../..
RESULTS_DIR  = $(RESULTS)
OPENROAD_CMD = sh -c 'test -f "$$ODB_FILE" && test -f "$$0" && \
  if [ -z "$$OPENHIGHWAY_OUT" ]; then cp $(SAMPLES)/6_finish.rpt $(REPORTS)/$$OPENHIGHWAY_REPORT; exit; fi; \
  if grep -q fail $$OPENHIGHWAY_ECO /dev/null; then echo "[ERROR] The ECO commands failed"; exit 1; fi; \
  cat "$$ODB_FILE" $$OPENHIGHWAY_ECO > $$OPENHIGHWAY_OUT.odb && cp "$${ODB_FILE%.odb}.sdc" $$OPENHIGHWAY_OUT.sdc'

DATABASE_synth     = 1_synth
DATABASE_floorplan = 2_floorplan
DATABASE_place     = 3_place
DATABASE_cts       = 4_cts

CLEANED = clean_floorplan clean_place clean_cts clean_route clean_finish
NUMBER_floorplan = 2
NUMBER_place     = 3
NUMBER_cts       = 4
NUMBER_route     = 5
NUMBER_finish    = 6

.PHONY: synth floorplan place cts route finish clean_all clean_metadata metadata-generate $(CLEANED)
synth floorplan place cts:
	@test -f $(SDC_FILE) && test -f $(VERILOG_FILES)
	@echo "ran $@ util=$(CORE_UTILIZATION)" | tee -a $(WORK_HOME)/history
	@mkdir -p $(RESULTS) && echo "$@ database" > $(RESULTS)/$(DATABASE_$@).odb
	@cp $(SDC_FILE) $(RESULTS)/$(DATABASE_$@).sdc
	@echo "$(YOSYS_FLAGS)" > $(WORK_HOME)/yosys_flags
# The real ones depend on files as well.
$(RESULTS)/4_cts.odb: $(VERILOG_FILES)
	@$(MAKE) cts
route: $(RESULTS)/4_cts.odb
	@echo "ran $@" >> $(WORK_HOME)/history
	@mkdir -p $(REPORTS) && cp $(SAMPLES)/5_route_drc.rpt $(REPORTS)
finish: route
	@mkdir -p $(RESULTS) && cp $(SAMPLES)/6_final.def $(RESULTS)
	@cp $(SAMPLES)/6_finish.rpt $(REPORTS)
	@echo layout > $(RESULTS)/6_final.gds
	@echo "final database" > $(RESULTS)/6_final.odb
clean_all:
	@echo clean_all >> $(WORK_HOME)/history
$(CLEANED):
	@echo $@ >> $(WORK_HOME)/history
	@rm -f $(RESULTS)/$(NUMBER_$(@:clean_%=%))_*
clean_metadata:
	@rm -f $(REPORTS)/metadata.json
metadata-generate:
	@mkdir -p $(REPORTS) && cp $(SAMPLES)/metadata.json $(REPORTS)
