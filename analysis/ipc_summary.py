"""Match the four application combinations within an outer repetition."""
import csv
import math
import sys
from collections import defaultdict
from pathlib import Path
from statistics import median

from filters import describe, interval

KEY = "backend scenario size clients filter depth count warmup mode".split()
METRICS = "imgs p99_us ru_utime_ms ru_stime_ms rss_end_kib".split()
CONTRASTS = [("c-c", "rust-c"), ("c-rust", "rust-rust"),
             ("c-c", "c-rust"), ("rust-c", "rust-rust"), ("c-c", "rust-rust")]


def order(reps):
    # Pair each order with its reverse to balance which implementation goes first.
    a, b, c, d = "c-c", "c-rust", "rust-rust", "rust-c"
    rounds = [(a, b, c, d), (d, c, b, a), (b, d, a, c), (c, a, d, b)]
    for i in range(reps):
        for pos, pair in enumerate(rounds[i % 4], 1):
            yield str(i + 1), str(pos), pair


def conditions(count, warmup, sizes):
    cases = set()
    for backend in ("pipe", "sysv_mq", "sysv_shm"):
        for size in sizes:
            cases.add((backend, "s1", size, "1", "gray", "1"))
        for clients in ("1", "2", "4"):
            cases.add((backend, "s2", "512", clients, "gray", "1"))
        for name in ("gray", "blur", "edge"):
            cases.add((backend, "s3", "512", "2", name, "1"))
        for depth in ("1", "4", "16"):
            cases.add((backend, "s4", "512", "1", "gray", depth))
    expected = {case + (count, warmup, "app") for case in cases}
    expected.add(("sysv_mq", "s5", "1024", "1", "gray", "1", count, warmup, "default"))
    return expected


def summarize(root):
    reps, count, warmup, *sizes = (root/"plan.txt").read_text().split()
    if not sizes or len(set(sizes)) != len(sizes) or not all(
            v.isdecimal() and int(v) > 0 for v in (reps, count, warmup, *sizes)):
        raise ValueError("invalid comparison plan")
    expected = conditions(count, warmup, sizes)
    schedule = list(order(int(reps)))
    with (root/"order.csv").open() as f:
        if list(map(tuple, csv.reader(f))) != schedule:
            raise ValueError("incomplete or invalid execution order")
    rows = defaultdict(dict)
    enlarged = any(root.glob("*-*/raw/s5-*-enlarged"))
    if enlarged:
        expected.add(("sysv_mq", "s5", "1024", "1", "gray", "1", count, warmup, "enlarged"))
    for rep, _, pair in schedule:
        folder = root/f"{rep}-{pair}"
        observed = set()
        for i in range(1, 6):
            with (folder/f"s{i}.csv").open() as source:
                for row in csv.DictReader(source):
                    key = tuple(row[k] for k in KEY)
                    if row["scenario"] != f"s{i}" or key in observed:
                        raise ValueError(("misplaced or duplicate condition", folder, key))
                    if not all(math.isfinite(float(row[k])) for k in METRICS):
                        raise ValueError(("invalid metric", folder, key))
                    observed.add(key)
                    rows[key, rep][pair] = row
        if observed != expected:
            raise ValueError(("incomplete comparison", folder, observed ^ expected))
    changes = defaultdict(list)
    for (key, rep), group in rows.items():
        for base, target in CONTRASTS:
            for metric in METRICS:
                delta = float(group[target][metric])-float(group[base][metric])
                changes[key, base, target, metric].append(delta)
    with (root/"summary.csv").open("w", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(KEY + ["baseline", "target", "metric", "repeats", "median_delta",
                               "q1", "q3", "iqr", "ci95_low", "ci95_high"])
        for (key, base, target, metric), values in changes.items():
            stats = describe(values) if len(values) > 1 else [median(values), "", "", ""]
            ci = interval(values) if len(values) >= 30 else ["", ""]
            writer.writerow([*key, base, target, metric, len(values), *stats, *ci])


if __name__ == "__main__":
    root = Path(sys.argv[1])
    if sys.argv[2:] == ["--order"]:
        reps = int((root/"plan.txt").read_text().split()[0])
        csv.writer(sys.stdout, lineterminator="\n").writerows(order(reps))
    else:
        summarize(root)
