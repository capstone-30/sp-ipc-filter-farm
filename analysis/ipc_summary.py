"""Match the four application combinations within an outer repetition."""
import csv
import sys
from collections import defaultdict
from pathlib import Path
from statistics import median

from filters import describe, interval

KEY = "backend scenario size clients filter depth count warmup mode".split()
METRICS = "imgs p99_us ru_utime_ms ru_stime_ms rss_end_kib".split()
CONTRASTS = [("c-c", "rust-c"), ("c-rust", "rust-rust"),
             ("c-c", "c-rust"), ("rust-c", "rust-rust"), ("c-c", "rust-rust")]


def summarize(root):
    rows = defaultdict(dict)
    with (root/"order.csv").open() as f:
        for rep, _, pair in csv.reader(f):
            for i in range(1, 6):
                with (root/f"{rep}-{pair}"/f"s{i}.csv").open() as source:
                    for row in csv.DictReader(source):
                        key = tuple(row[k] for k in KEY)
                        if pair in rows[key, rep]:
                            raise ValueError(("duplicate condition", key, rep, pair))
                        rows[key, rep][pair] = row
    changes = defaultdict(list)
    for (key, rep), group in rows.items():
        if set(group) != {"c-c", "rust-c", "c-rust", "rust-rust"}:
            raise ValueError(("incomplete comparison", key, rep))
        for base, target in CONTRASTS:
            for metric in METRICS:
                delta = float(group[target][metric])-float(group[base][metric])
                changes[key, base, target, metric].append(delta)
    if not changes:
        raise ValueError("no matching observations")
    with (root/"summary.csv").open("w", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(KEY + ["baseline", "target", "metric", "repeats", "median_delta",
                               "q1", "q3", "iqr", "ci95_low", "ci95_high"])
        for (key, base, target, metric), values in changes.items():
            stats = describe(values) if len(values) > 1 else [median(values), "", "", ""]
            ci = interval(values) if len(values) >= 30 else ["", ""]
            writer.writerow([*key, base, target, metric, len(values), *stats, *ci])


if __name__ == "__main__":
    summarize(Path(sys.argv[1]))
