"""Paired RGB filter experiments. Each timing comes from a fresh process."""
import csv
import hashlib
import os
import platform
import random
import re
import shlex
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path
from statistics import median, quantiles

BINS = {"c": os.getenv("FILTER_C", "build/filter-c"),
        "rust": str(Path(os.getenv("CARGO_TARGET_DIR", "rust/target")) / "release/filters")}
FILTERS = ("gray", "blur", "edge")
SEED = 731
VARIANTS = ("controlled", "idiomatic")


def photo(path):
    data = Path(path).read_bytes()
    sep = rb"(?:\s|#[^\n]*\n)+"
    header = re.match(rb"P6" + sep + rb"(\d+)" + sep + rb"(\d+)" + sep + rb"255\s", data)
    if not header:
        raise ValueError("expected P6 with maxval 255")
    w, h = map(int, header.groups())
    pixels = data[header.end():]
    if len(pixels) == w*h*3+1 and data[header.end()-1:header.end()+1] == b"\r\n":
        pixels = pixels[1:]
    if not (1 <= w <= 2048 and 1 <= h <= 2048 and len(pixels) == w*h*3):
        raise ValueError("bad P6 dimensions or length")
    return w, h, pixels


def pixels_for(kind, w, h):
    n = w*h*3
    if kind == "random":
        return random.Random(SEED).randbytes(n)
    if kind == "solid":
        return bytes([123])*n
    # The low byte repeats every 4096 positions.
    pattern = bytes(((i*73) ^ (i >> 4)) & 255 for i in range(4096))
    return (pattern * ((n+4095)//4096))[:n]


def run(lang, w, h, index, warm, count, variant, pixels):
    cmd = [BINS[lang], *map(str, (w, h, index, warm, count))]
    if lang == "rust":
        cmd.append(variant)
    proc = subprocess.run(cmd, input=pixels, capture_output=True, timeout=300)
    if proc.returncode or len(proc.stdout) != len(pixels) or not proc.stderr.strip().isdigit():
        raise RuntimeError((cmd, proc.returncode, proc.stderr[:500]))
    return proc.stdout, int(proc.stderr)


def check():
    for w, h in [(1, 1), (1, 7), (2, 1), (3, 3), (17, 17), (31, 19), (512, 512)]:
        for kind in ("pattern", "random", "solid"):
            data = pixels_for(kind, w, h)
            for i in range(3):
                ref, _ = run("c", w, h, i, 0, 1, "", data)
                for variant in VARIANTS:
                    if run("rust", w, h, i, 0, 1, variant, data)[0] != ref:
                        raise ValueError((w, h, kind, i, variant))
    print("All filter outputs match across 7 shapes, 3 inputs and 2 Rust variants")


def describe(values):
    q1, mid, q3 = quantiles(values, n=4, method="inclusive")
    return mid, q1, q3, q3-q1


def interval(ratios):
    rng = random.Random(SEED)
    samples = sorted(median(rng.choices(ratios, k=len(ratios))) for _ in range(4000))
    return samples[99], samples[3899]


def environment(out, langs):
    with tarfile.open(out/"source.tar", "w") as archive:
        for name in ("Makefile", "c/Makefile", "c/src/common/filter.c", "c/src/common/filter.h",
                     "rust/Cargo.toml", "rust/Cargo.lock", "rust/src", "rust/ipc", "analysis"):
            if not Path(name).exists():
                continue
            archive.add(name, filter=lambda info: None if "__pycache__" in info.name else info)
    commands = [["git", "rev-parse", "HEAD"], ["git", "status", "--short"],
                ["lscpu"] if sys.platform == "linux" else ["sysctl", "-n", "machdep.cpu.brand_string"]]
    if "c" in langs:
        commands.append([*shlex.split(os.getenv("CC", "cc")), "--version"])
    if "rust" in langs:
        commands.append(["rustc", "-Vv"])
    with (out/"environment.txt").open("w") as f:
        print(platform.platform(), sys.version, "seed", SEED, file=f)
        for key in ("CC", "CFLAGS", "FILTER_FLAGS", "RUSTFLAGS", "CARGO_PROFILE_RELEASE_OPT_LEVEL", "PHOTO"):
            print(key, os.getenv(key, ""), file=f)
        print("rust profile=release opt-level=2 (see Cargo.toml and overrides)", file=f)
        print("logical_cpus", os.cpu_count(), file=f)
        if hasattr(os, "sched_getaffinity"):
            print("affinity", sorted(os.sched_getaffinity(0)), file=f)
        for cmd in commands:
            print(shlex.join(cmd), file=f, flush=True)
            try:
                subprocess.run(cmd, stdout=f, stderr=f)
            except FileNotFoundError:
                print("unavailable", file=f)
        for lang in langs:
            print(lang, hashlib.sha256(Path(BINS[lang]).read_bytes()).hexdigest(), file=f)


def bench(mode):
    langs = ("c", "rust") if mode == "comparison" else (mode,)
    pairs = int(os.getenv("PAIRS", "30"))
    warm = int(os.getenv("PREHEAT", "3"))
    sizes = list(map(int, os.getenv("SIZES", "64 256 512 1024 2048").split()))
    if pairs < 2 or not 1 <= warm <= 1000000 or not sizes or len(set(sizes)) != len(sizes) or any(
            not 1 <= n <= 2048 for n in sizes):
        raise ValueError("need PAIRS >= 2, positive PREHEAT and distinct SIZES in 1..2048")
    inputs = {(n, n, k): pixels_for(k, n, n) for n in sizes for k in ("pattern", "solid", "random")}
    if os.getenv("PHOTO"):
        w, h, data = photo(os.environ["PHOTO"])
        inputs[w, h, "photo"] = data
    variants = VARIANTS if "rust" in langs else ("controlled",)
    cases = [(w, h, kind, name, v) for w, h, kind in inputs for name in FILTERS for v in variants]
    random.Random(SEED).shuffle(cases)
    root = Path("results")/mode
    root.mkdir(parents=True, exist_ok=True)
    out = Path(tempfile.mkdtemp(prefix="run.", dir=root))
    print(out, flush=True)
    environment(out, langs)
    keys = ["width", "height", "input", "filter", "variant"]
    summary = []
    with (out/"filters.csv").open("w", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(keys + ["pair", "order", "language", "warmup", "iterations", "total_ns",
                                "input_sha256", "output_sha256"])
        for j, case in enumerate(cases):
            w, h, kind, name, variant = case
            data = inputs[w, h, kind]
            digest = hashlib.sha256(data).hexdigest()
            count = min(10000, max(1, 1048576//(w*h)))
            times = {lang: [] for lang in langs}
            expected = None
            for pair in range(pairs):
                order = langs if (j+pair) % 2 == 0 else langs[::-1]
                for pos, lang in enumerate(order):
                    rgb, elapsed = run(lang, w, h, FILTERS.index(name), warm, count, variant, data)
                    if expected is None:
                        expected = rgb
                        output_hash = hashlib.sha256(rgb).hexdigest()
                    if rgb != expected or elapsed <= 0:
                        raise ValueError(("output mismatch or invalid timing", case, pair, lang))
                    writer.writerow([*case, pair+1, pos+1, lang, warm, count, elapsed, digest, output_hash])
                    times[lang].append(elapsed/count)
            f.flush()
            for lang in langs:
                summary.append([*case, pairs, lang+"_ns", *describe(times[lang]), "", ""])
            if len(langs) == 2:
                ratios = [r/c for r, c in zip(times["rust"], times["c"])]
                summary.append([*case, pairs, "rust_over_c", *describe(ratios), *interval(ratios)])
    with (out/"summary.csv").open("w", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(keys + ["pairs", "metric", "median", "q1", "q3", "iqr", "ci95_low", "ci95_high"])
        writer.writerows(summary)


if __name__ == "__main__":
    if sys.argv[1] == "check":
        check()
    else:
        bench(sys.argv[1])
