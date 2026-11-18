#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
combinations=(c-c c-rust rust-rust rust-c)
for pair in "${combinations[@]}"; do
    dir="$work/$pair"
    mkdir -p "$dir/tests"
    ln -s "$root/build/${pair%-*}/server" "$dir/server"
    ln -s "$root/build/${pair#*-}/client" "$dir/client"
    ln -s "$root/pipe_run" "$dir/"
    if [[ $1 == test ]]; then
        echo "server-client $pair"
        ln -s "$root/clean_ipc" "$dir/"
        ln -s "$root/tests/test_images" "$root/tests/test_app_protocol" "$dir/tests/"
        cp tests/test_app.sh tests/test_clean.sh "$dir/tests/"
        timeout -k 5 60 bash "$dir/tests/test_clean.sh"
        for ipc in sysv_mq sysv_shm; do
            (cd "$dir" && timeout 20 "$root/tests/test_client_protocol" "$ipc")
            APP_TEST_SIDE=64 timeout -k 10 240 bash "$dir/tests/test_app.sh" "$ipc"
        done
        (
            cd "$dir"
            timeout -k 5 60 ./pipe_run --clients=3 --size=64 --filter=gray,blur,edge \
                --count=32 --warmup=5 --depth=4 --quiet --output=raw
            "$root/bench/aggregate" raw pipe cross 64 3 mixed 4 32 5 1 check 12288 summary.csv
            for id in 1 2 3; do
                cmp "client-$id-output.ppm" "$work/c-c/client-$id-output.ppm"
            done
        )
    fi
done
[[ $1 == bench ]] || exit 0
mkdir -p results/ipc
out=$(mktemp -d "$root/results/ipc/run.XXXXXXXX")
echo "$out"
reps=${REPEATS:-4}
[[ $reps =~ ^[1-9][0-9]*$ ]] || exit 2
export APP_SIZES=${APP_SIZES:-"64 80 96 104 256 512 1024 2048"}
printf '%s %s %s %s\n' "$reps" "${COUNT:-1000}" "${WARMUP:-100}" "$APP_SIZES" > "$out/plan.txt"
python3 analysis/ipc_summary.py "$out" --order > "$out/order.csv"
while IFS=, read -r rep position pair; do
    RESULTS="$out/$rep-$pair" REPEATS=1 APP_DIR="$work/$pair" \
        bash bench/run_bench.sh app </dev/null
done < "$out/order.csv"
python3 analysis/ipc_summary.py "$out"
