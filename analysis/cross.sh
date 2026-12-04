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
    ln -s "$root/pipe_run" "$dir/pipe_run"
    ln -s "$root/tests/test_images" "$root/tests/test_app_protocol" "$dir/tests/"
    cp tests/test_app.sh "$dir/tests/"
    if [[ $1 == test ]]; then
        echo "server-client $pair"
        for ipc in sysv_mq sysv_shm; do
            (cd "$dir" && "$root/tests/test_client_protocol" "$ipc")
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
for ((i=0;i<reps;i++)); do
    for ((j=0;j<4;j++)); do
        pair=${combinations[(i+j)%4]}
        printf '%s,%s,%s\n' "$((i+1))" "$((j+1))" "$pair" >> "$out/order.csv"
        RESULTS="$out/$((i+1))-$pair" REPEATS=1 APP_DIR="$work/$pair" \
            bash bench/run_bench.sh app
    done
done
python3 analysis/ipc_summary.py "$out"
