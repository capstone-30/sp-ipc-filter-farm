import csv
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import filters
import ipc_summary


class ComparisonTests(unittest.TestCase):
    def test_statistics(self):
        self.assertEqual(filters.describe([4, 1, 2, 3]), (2.5, 1.75, 3.25, 1.5))
        self.assertEqual(filters.interval([2.0]*30), (2.0, 2.0))

    def test_photo(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)/"input.ppm"
            path.write_bytes(b"P6\n# sample\n2 1\n255\n\n\0\1\2\3\4")
            self.assertEqual(filters.photo(path), (2, 1, b"\n\0\1\2\3\4"))
            path.write_bytes(b"P6\n2 1\n255\nabc")
            with self.assertRaises(ValueError):
                filters.photo(path)

    def test_malformed_input(self):
        cases = [(0, 1, b""), (1, 0, b""), (2049, 1, b""), (1, 2049, b""),
                 (2**64, 1, b""), (1, 1, b"ab"), (1, 1, b"abcd")]
        for variant in ("c", *filters.VARIANTS):
            for width, height, pixels in cases:
                binary = filters.BINS["c" if variant == "c" else "rust"]
                cmd = [binary, str(width), str(height), "0", "0", "1"]
                if variant != "c":
                    cmd.append(variant)
                result = filters.subprocess.run(cmd, input=pixels, capture_output=True)
                bad_size = width != 1 or height != 1
                self.assertEqual(result.returncode, 2 if variant == "c" and bad_size else 1)
                self.assertNotIn(b"Sanitizer", result.stderr)
                self.assertNotIn(b"runtime error:", result.stderr)
                self.assertFalse(result.stdout)

    @patch.dict(os.environ, SIZES="1", PAIRS="2", PHOTO="")
    @patch("filters.environment")
    def test_order_and_rejection(self, _):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            with patch("filters.tempfile.mkdtemp", return_value=folder):
                with patch("filters.run", side_effect=[(b"abc", 1), (b"def", 1)]):
                    with self.assertRaises(ValueError):
                        filters.bench("comparison")
                self.assertFalse((root/"summary.csv").exists())
                with patch("filters.run", return_value=(b"abc", 1)):
                    filters.bench("comparison")
            with (root/"filters.csv").open() as f:
                rows = list(csv.DictReader(f))
            self.assertEqual(len(rows), 72)
            for i in range(0, len(rows), 4):
                a, b, c, d = [r["language"] for r in rows[i:i+4]]
                self.assertNotEqual(a, b)
                self.assertEqual((a, b), (d, c))

    def test_ipc_balance_and_missing_conditions(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root/"plan.txt").write_text("4 2 1 64")
            schedule = list(ipc_summary.order(4))
            with (root/"order.csv").open("w") as f:
                csv.writer(f).writerows(schedule)
            cases = ipc_summary.conditions("2", "1", ["64"])
            self.assertEqual(len(cases), 31)
            self.assertEqual(len({(pos, pair) for _, pos, pair in schedule}), 16)
            for rep, pos, pair in schedule:
                d = root/f"{rep}-{pair}"
                d.mkdir()
                for i in range(1, 6):
                    with (d/f"s{i}.csv").open("w") as f:
                        writer = csv.writer(f)
                        writer.writerow(ipc_summary.KEY + ipc_summary.METRICS)
                        for key in cases:
                            if key[1] == f"s{i}":
                                writer.writerow([*key, 100+int(pos), 1, 1, 1, 1])
            ipc_summary.summarize(root)
            with (root/"summary.csv").open() as f:
                rows = list(csv.DictReader(f))
            self.assertEqual(len(rows), 31*5*5)
            self.assertTrue(all(float(row["median_delta"]) == 0 for row in rows))
            s5 = root/"1-c-c"/"s5.csv"
            original = s5.read_text()
            s5.write_text(original + original.splitlines()[-1] + "\n")
            with self.assertRaisesRegex(ValueError, "duplicate"):
                ipc_summary.summarize(root)
            s5.write_text(original)
            for path in root.glob("3-*/s4.csv"):
                path.write_text(path.read_text().splitlines()[0]+"\n")
            with self.assertRaisesRegex(ValueError, "incomplete comparison"):
                ipc_summary.summarize(root)
            (root/"order.csv").write_text("")
            with self.assertRaisesRegex(ValueError, "execution order"):
                ipc_summary.summarize(root)


if __name__ == "__main__":
    unittest.main()
