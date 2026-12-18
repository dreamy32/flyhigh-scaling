import argparse
import csv
import io
import json
import sys
import zipfile
from bisect import bisect_left, bisect_right
from collections import Counter
from statistics import median

WAYS = {"0": "through DWM", "1": "past DWM, hardware plane", "2": "past DWM, direct flip"}
BEFORE_MS = 60


def share(values, part):
    values = sorted(values)
    return values[round((len(values) - 1) * part)] if values else 0.0


def number(text):
    return float(text) if text else None


def read(path):
    with zipfile.ZipFile(path) as archive:
        facts = json.loads(archive.read("session.json"))
        seconds = list(csv.DictReader(io.StringIO(archive.read("seconds.csv").decode())))
        log = [json.loads(line) for line in archive.read("log.jsonl").decode().splitlines()]
        events = []
        for name in sorted(name for name in archive.namelist() if name.startswith("frames-")):
            for line in archive.read(name).decode().splitlines():
                if line.startswith("#") or line.count(",") < 3:
                    continue
                at, kind, *rest = line.split(",")
                events.append((float(at), kind, rest))
    events.sort(key=lambda event: event[0])
    return facts, seconds, events, log


class Track:

    def __init__(self, pairs):
        self.times = [at for at, _ in pairs]
        self.values = [value for _, value in pairs]

    def between(self, start, end):
        return self.values[bisect_left(self.times, start) : bisect_right(self.times, end)]


def gaps(times):
    return [(b - a, a, b) for a, b in zip(times, times[1:])]


def hitches(times, refresh):
    found = []
    waits = gaps(times)
    for index, (wait, start, end) in enumerate(waits):
        if wait < refresh * 2.4:
            continue
        around = [w for w, _, _ in waits[max(0, index - 60) : index + 60]]
        usual = median(around)
        if wait > max(usual * 2, usual + refresh * 1.5):
            found.append((wait, usual, start, end))
    return found


def reason(start, end, tracks, usual):
    look = start - BEFORE_MS
    new = tracks["new"].times
    first = max(bisect_left(new, look) - 1, 0)
    waits = gaps(new[first : bisect_right(new, end) + 1])
    wait, since, until = max(waits, default=(0, 0, 0))
    if wait > max(usual["new"] * 1.8, usual["new"] + 8):
        between = Counter(tracks["captured"].between(since + 0.01, until - 0.01))
        if between["busy"]:
            return "capture had no free texture", f"{between['busy']} frames dropped"
        if between["same"] > 1:
            return "the game's picture stood still", f"{wait:.0f} ms, {between['same']} repeats"
        return "no new frame from the game", f"{wait:.0f} ms, usually {usual['new']:.0f}"
    pairs = [cost for cost in tracks["pair"].between(look, end) if cost is not None]
    if pairs and max(pairs) > usual["pair"] * 2.5 + 1:
        return "the GPU was busy", f"a pair took {max(pairs):.1f} ms, usually {usual['pair']:.1f}"
    made = tracks["made"].between(look, end)
    if made and max(made) > usual["made"] * 2.5 + 1:
        return (
            "the GPU was busy",
            f"an in-between took {max(made):.1f} ms, usually {usual['made']:.1f}",
        )
    if skipped := len(tracks["skipped"].between(look, end)):
        return "in-betweens came too late", f"{skipped} not made"
    return "the output or Windows held it", ""


def table(title, values):
    print(f"\n{title}")
    for name, value in values:
        print(f"  {name:<22}{value}")


def main():
    parser = argparse.ArgumentParser(
        description="What a diagnostics recording says: the computer, how the session ran, its hitches and why."
    )
    parser.add_argument("recording")
    parser.add_argument("--worst", type=int, default=15, help="hitches to list")
    options = parser.parse_args()
    sys.stdout.reconfigure(encoding="utf-8")
    facts, seconds, events, log = read(options.recording)

    computer, source = facts["computer"], facts["source"]
    gpus = {gpu["id"]: gpu for gpu in computer["gpus"] if gpu["memory_mb"]}.values()
    table(
        f"{source['application']}, FlyHighScaling {facts['app']}, FlyHigh {facts['engine']}",
        [
            ("Windows", computer["windows"]),
            ("CPU", f"{computer['cpu']}, {computer['threads']} threads"),
            ("RAM", f"{computer['ram_mb'] / 1024:.0f} GB"),
            *(
                ("GPU", f"{gpu['name']}, {gpu['memory_mb'] / 1024:.0f} GB, driver {gpu['driver']}")
                for gpu in gpus
            ),
            *(("Monitor", f"{m['label']}, {m['hz']} Hz") for m in computer["monitors"]),
            (
                "Source",
                f"{source['size'][0]} x {source['size'][1]} at {source['monitor_hz']} Hz"
                + (", fills the monitor" if source["fills_monitor"] else ""),
            ),
            (
                "Windows' settings",
                ", ".join(
                    f"{name} {computer[name]}"
                    for name in (
                        "gpu_scheduling",
                        "overlay_test_mode",
                        "directx",
                        "game_mode",
                        "on_battery",
                    )
                    if computer[name] not in (None, False)
                )
                or "all by default",
            ),
            (
                "Output",
                ", ".join(k for k in ("preview", "tearing", "uncapped") if facts["settings"][k])
                or "synced",
            ),
        ],
    )
    for stream in dict.fromkeys(e["message"] for e in log if e["event"] == "stream.created"):
        print(f"  {'Generated':<22}{stream}")
    generation = facts["settings"]["generation"]
    print("  " + ", ".join(f"{key} {value}" for key, value in generation.items()))

    def track(kind, value=lambda rest: None, wanted=lambda rest: True):
        return Track([(at, value(r)) for at, k, r in events if k == kind and wanted(r)])

    tracks = {
        "captured": track("c", lambda r: r[0]),
        "new": track("c", wanted=lambda r: r[0] == "new"),
        "pair": track("s", lambda r: number(r[4])),
        "made": track("m", lambda r: float(r[2])),
        "skipped": track("x"),
    }
    shown = [(at, r) for at, kind, r in events if kind == "p"]
    if not shown or not seconds:
        print("\nNothing was shown.")
    else:
        times = [at for at, _ in shown]
        refresh = 1000 / max(source["monitor_hz"], 30)
        span = (times[-1] - times[0]) / 1000 or 1
        column = lambda name: [float(row[name] or 0) for row in seconds]
        usual = {
            "new": median(wait for wait, _, _ in gaps(tracks["new"].times) or [(0, 0, 0)]),
            "pair": median([cost for cost in tracks["pair"].values if cost is not None] or [0]),
            "made": median(tracks["made"].values or [0]),
        }
        latency = [float(r[3]) + float(r[5]) for _, r in shown]
        ways = Counter(r[6] for _, r in shown)
        kinds = Counter(r[0] for _, r in shown)
        away = sum(row["game_in_front"] == "0" for row in seconds)
        memory = max((gpu["memory_mb"] for gpu in gpus), default=0)
        table(
            f"{float(seconds[-1]['s']):.0f} s recorded, frames for the last {span:.0f} s",
            [
                ("New frames", f"{len(tracks['new'].times) / span:.1f} a second"),
                ("Shown", f"{len(shown) / span:.1f} a second"),
                ("Latency", f"{median(latency):.1f} ms, p95 {share(latency, 0.95):.1f}"),
                (
                    "Waits on screen",
                    f"p50 {share([w for w, _, _ in gaps(times)], 0.5):.1f} ms, "
                    f"p99 {share([w for w, _, _ in gaps(times)], 0.99):.1f}",
                ),
                (
                    "Reached the screen",
                    ", ".join(
                        f"{WAYS.get(way, 'unknown')} {count / len(shown):.0%}"
                        for way, count in ways.most_common()
                    ),
                ),
                ("Late in-betweens", f"{kinds['f']} shown as real frames"),
                ("GPU time", f"pair {usual['pair']:.1f} ms, in-between {usual['made']:.1f} ms"),
                (
                    "GPU",
                    f"{median(column('gpu_all')):.0%}, ours {median(column('gpu_own')):.0%}; "
                    f"past 95% for {sum(load > 0.95 for load in column('gpu_all'))} s",
                ),
                (
                    "Video memory",
                    f"up to {max(column('vram_all_mb')) / 1024:.1f} of {memory / 1024:.0f} GB, "
                    f"ours {max(column('vram_own_mb')) / 1024:.1f}",
                ),
                (
                    "CPU",
                    f"{median(column('cpu_all')):.0%}, at most {max(column('cpu_all')):.0%}, "
                    f"ours {median(column('cpu_own')):.1%}",
                ),
                ("RAM left", f"{min(column('ram_free_mb')) / 1024:.1f} GB at least"),
                ("In the background", f"{away} s"),
            ],
        )

        found = [
            (wait, start, *reason(start, end, tracks, usual))
            for wait, _, start, end in hitches(times, refresh)
        ]
        causes = Counter(why for _, _, why, _ in found)
        lost = Counter()
        for wait, _, why, _ in found:
            lost[why] += wait
        table(
            f"{len(found)} hitches, {len(found) / span * 60:.1f} a minute",
            [(f"{count} x", f"{why}, {lost[why]:.0f} ms") for why, count in causes.most_common()],
        )
        load = {int(float(row["s"])): row for row in seconds}
        if found:
            print(f"\nThe worst {min(options.worst, len(found))}")
        for wait, start, why, detail in sorted(found, reverse=True)[: options.worst]:
            row = load.get(int(start / 1000) + 1, seconds[-1])
            print(
                f"  {start / 60000:3.0f}:{start / 1000 % 60:04.1f}  {wait:6.1f} ms  "
                f"GPU {float(row['gpu_all']):4.0%}  CPU {float(row['cpu_all']):4.0%}  "
                f"{why}{': ' + detail if detail else ''}"
            )

    bad = [entry for entry in log if entry["level"] in ("warn", "error")]
    if bad:
        table("From the log", [])
        for (event, message), count in Counter((e["event"], e["message"]) for e in bad).items():
            print(f"  {count} x {event}: {message[:200]}")


if __name__ == "__main__":
    main()
