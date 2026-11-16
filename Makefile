.DEFAULT_GOAL := all
include c/Makefile

# 제출 패키지와 IPC 스냅샷은 Cargo 없이 동작한다.
ifneq ($(wildcard rust/Cargo.toml),)
.PHONY: build build-rust test-rust test-all test-compare bench-c bench-rust compare clean-rust

build: build-c build-rust
build-rust:
	cargo build --release --locked --manifest-path rust/Cargo.toml
test-rust:
	cargo test --locked --manifest-path rust/Cargo.toml
clean-rust:
	cargo clean --manifest-path rust/Cargo.toml

export CARGO_TARGET_DIR ?= $(CURDIR)/rust/target
export CC CFLAGS FILTER_FLAGS
FILTER_FLAGS = $(CFLAGS) -ffp-contract=off
.PHONY: compare-smoke build/filter-c
build/filter-c: analysis/filter.c c/src/common/filter.c c/src/common/filter.h
	@mkdir -p $(@D)
	$(CC) $(FILTER_FLAGS) -Ic/src/common -o $@ $(filter %.c,$^)

test-all: test-c test-comparison
.PHONY: test-comparison test-comparison-sanitize
test-comparison: test-rust compare-smoke
	python3 analysis/test_comparison.py
test-comparison-sanitize: build-rust
	@mkdir -p build
	$(CC) $(FILTER_FLAGS) -g -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer -Ic/src/common -o build/filter-sanitize analysis/filter.c c/src/common/filter.c
	FILTER_C=build/filter-sanitize python3 analysis/filters.py check
	FILTER_C=build/filter-sanitize python3 analysis/test_comparison.py
test-compare: build/filter-c build-rust
	python3 analysis/filters.py check
bench-c: build/filter-c
	python3 analysis/filters.py c
bench-rust: build-rust
	python3 analysis/filters.py rust
compare-smoke: test-compare
	SIZES="3 64" PAIRS=2 PREHEAT=1 python3 analysis/filters.py comparison
compare: test-compare
	python3 analysis/filters.py comparison

.PHONY: build-cross test-cross compare-ipc
build-cross:
	@test "$$(uname -s)" = Linux || { echo "Linux required"; exit 1; }
	$(MAKE) -B CFLAGS="$(FILTER_FLAGS)" pipe_run clean_ipc bench/aggregate bench/inspect tests/test_images tests/test_app_protocol tests/test_client_protocol
	@mkdir -p build/c build/rust
	cargo build --release --locked --manifest-path rust/Cargo.toml --lib --features ipc
	$(CC) $(FILTER_FLAGS) -o build/c/server c/src/server.c $(filter %.c,$(APP_COMMON)) $(IPCSRC) $(LDLIBS)
	$(CC) $(FILTER_FLAGS) -o build/c/client c/src/client.c $(filter %.c,$(APP_COMMON)) $(IPCSRC) $(LDLIBS)
	$(CC) $(FILTER_FLAGS) -Ic/src/common -o build/rust/server rust/ipc/bridge.c $(filter-out %/filter.c %/bqueue.c,$(filter %.c,$(APP_COMMON))) $(IPCSRC) "$(CARGO_TARGET_DIR)/release/libipc_filter_farm.a" $(LDLIBS) -ldl -lm
	ln -sf server build/rust/client

test-cross: test-compare build-cross
	timeout 20s python3 analysis/test_disconnect.py
	bash analysis/cross.sh test
compare-ipc: test-cross
	bash analysis/cross.sh bench
endif

.PHONY: build-c test-c
build-c: all
test-c: test
