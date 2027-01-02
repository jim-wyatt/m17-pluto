#!/usr/bin/env python3
"""Judges one run of a radio test loop. The plan says what was to be sent, the report
says what another receiver found. Neither file is trusted. It needs no radio and no
network. README.md beside this has the formats and the names of the checks.

usage: loop_check.py PLAN.json REPORT.json

It ends with 0 if everything passed, 1 if a check failed, and 2 if the files cannot
be judged."""

import hashlib
import json
import math
import os
import re
import stat
import sys
from datetime import datetime, timezone

USAGE = "usage: loop_check.py PLAN.json REPORT.json"

# The limits of the transmitter, the same as in the Rust code, which a test checks.
CHANNELS_HZ = (440_925_000, 440_950_000, 440_975_000, 441_025_000, 441_050_000,
               441_075_000, 441_100_000, 441_125_000, 441_150_000, 441_175_000)
TX_MIN_GAIN_DB = -89.75
TX_MAX_GAIN_DB = -20.0
MAX_FRAMES = 180 * 25 - 1  # in one transmission, preamble and end marker included
# One transmission at most, and on the air at most this much within any window.
TX_MAX_S = 180.0
AIR_MAX_S = 600.0
AIR_WINDOW_S = 900.0

FRAME_S = 0.04
# Frames on the air beyond those counted: preamble, end marker and, for voice, the link setup.
MORE_FRAMES = {"voice": 3, "bert": 2}
LENGTH_OFF_S = 0.05
TEXT_MIN_S = 0.1
TEXT_MAX_S = 2.0  # the longest packet is about 1.4 s
CARRIER_OFF_S = 0.5  # of a seen carrier's length
SIGNAL_MIN_S = 3.0  # a transmission this long has its signal judged
RECORDING_MAX_S = 3600.0
START_OFF_S = 1.5
MARGIN_S = 2.0  # of the recording, before the first event and after the last
SLACK_S = 1e-6  # for sums of fractions
MAX_BYTES = 8 * 1024 * 1024
MAX_ITEMS = 1000

# The checks that every report has.
NAMES = ("recording_complete", "recording_covers_plan", "receiver_not_overloaded",
         "receiver_branches_equal", "nothing_unplanned", "number_of_transmissions",
         "times_as_planned", "length_of_each", "contents_whole", "sender_right", "end_marker",
         "independent_decoders", "carrier_offset", "deviation", "symbol_rate",
         "modulation_error", "residual_carrier")
# The checks that a report may have. They may always be "not judged", but need a reason.
MORE_NAMES = ("image",)
# For these, "not judged" is a failure: always, or whenever a transmission is planned.
ALWAYS_JUDGED = ("nothing_unplanned", "recording_complete", "recording_covers_plan",
                 "receiver_not_overloaded")
JUDGED_IF_SENT = ("number_of_transmissions", "times_as_planned", "length_of_each",
                  "contents_whole", "independent_decoders", "carrier_offset")
# These, if a voice or bit error test of SIGNAL_MIN_S or more is planned.
SIGNAL_CHECKS = ("deviation", "symbol_rate", "modulation_error", "residual_carrier")
# These too, if a transmission of one of these kinds is planned.
JUDGED_IF_KIND = {"sender_right": ("voice", "text"), "end_marker": ("voice",)}
# These need to know which transmission is which. With the wrong number, nobody does.
NEEDS_EACH = ("times_as_planned", "length_of_each", "contents_whole", "sender_right",
              "end_marker", "independent_decoders", "carrier_offset", *SIGNAL_CHECKS, "image")
# Nobody knows these without a decoder.
DECODED = ("contents_whole", "sender_right", "end_marker", "independent_decoders")
# A carrier this weak may be below the receiver's noise, so it need not be seen.
UNSEEN_MAX_GAIN_DB = -60.0
# A check of ours may fail if the plan expects the report's check beside it to fail.
TWINS = {"transmission ids": "number_of_transmissions", "starts": "times_as_planned",
         "lengths": "length_of_each", "between": "nothing_unplanned",
         "recording has a length": "recording_complete",
         "recording not clipped": "receiver_not_overloaded",
         "recording lost nothing": "recording_complete",
         "recording covers the plan": "recording_covers_plan",
         "each decoded": "independent_decoders"}
# Checks of ours that no plan can expect to fail.
MUST_PASS = ("plan channel", "plan gain", "plan transmission time", "plan time on air",
             "plan overlap", "same run", "same plan", "report agrees with itself",
             "report overlap", "kinds as planned", "decoder named", "decoders ran",
             "carriers listed", "carrier times", "loud carriers seen", "must_fail")


class Bad(Exception):
    """The files cannot be judged."""


def clean(text):
    """Text of a file, safe to print within one line."""
    text = "".join(c if " " <= c <= "~" else "?" for c in text[:201])
    return text if len(text) <= 200 else text[:200] + "..."


def unique(pairs):
    found = dict(pairs)
    if len(found) != len(pairs):
        raise Bad("a key is there twice")
    return found


def not_a_number(text):
    raise Bad(f"{text} is not a number")


def parse(data, name):
    if len(data) > MAX_BYTES:
        raise Bad(f"{name}: larger than {MAX_BYTES} bytes")
    try:
        value = json.loads(data.decode("utf-8"), object_pairs_hook=unique,
                           parse_constant=not_a_number)
    except Bad as why:
        raise Bad(f"{name}: {why}") from None
    except RecursionError:
        raise Bad(f"{name}: nested too deeply") from None
    except ValueError:
        raise Bad(f"{name}: not valid JSON, or a number with too many digits") from None
    if not isinstance(value, dict):
        raise Bad(f"{name}: not a JSON object")
    if value.get("format") != 1 or type(value["format"]) is not int:
        raise Bad(f"{name}: format is not 1")
    return value


def field(where, key, kind, name):
    """where[key], which has to be there and be of this kind."""
    if key not in where:
        raise Bad(f"{name}.{key} is missing")
    value = where[key]
    if kind is float:
        # A bool is an int to Python. 1e999 is read as infinity.
        if type(value) not in (int, float) or not -1e12 <= value <= 1e12:
            raise Bad(f"{name}.{key} is not a usable number")
    elif type(value) is not kind:
        words = {str: "a string", int: "a whole number", bool: "true or false",
                 list: "a list", dict: "an object"}
        raise Bad(f"{name}.{key} is not {words[kind]}")
    elif kind is int and not -10**12 <= value <= 10**12:
        raise Bad(f"{name}.{key} is too large")
    elif kind is list and len(value) > MAX_ITEMS:
        raise Bad(f"{name}.{key} has more than {MAX_ITEMS} entries")
    return value


def objects(where, key, name):
    for index, value in enumerate(field(where, key, list, name)):
        if not isinstance(value, dict):
            raise Bad(f"{name}.{key}[{index}] is not an object")
        yield value, f"{name}.{key}[{index}]"


def utc(where, key, name):
    """A time such as 2000-01-01T12:00:00.5Z, in seconds."""
    text = field(where, key, str, name)
    found = re.fullmatch(r"(\d{4})-(\d\d)-(\d\d)T(\d\d):(\d\d):(\d\d)(\.\d{1,9})?Z",
                         text, re.ASCII)
    try:
        if not found:
            raise ValueError
        when = datetime(*map(int, found.groups()[:6]), tzinfo=timezone.utc)
    except ValueError:
        raise Bad(f"{name}.{key} is not a UTC time") from None
    return when.timestamp() + float(found[7] or 0)


def read_plan(plan):
    field(plan, "run", str, "plan")
    field(plan, "program", str, "plan")
    field(plan, "channel_hz", int, "plan")
    sent = {}
    for entry, name in objects(plan, "transmissions", "plan"):
        number = field(entry, "id", int, name)
        if number in sent:
            raise Bad(f"{name}: id {number} is there twice")
        kind = field(entry, "kind", str, name)
        one = {"kind": kind, "start": utc(entry, "start_utc", name),
               "gain": field(entry, "gain_db", float, name)}
        if kind not in ("voice", "text", "bert"):
            raise Bad(f"{name}.kind is not voice, text or bert")
        if kind != "bert":
            field(entry, "src", str, name)
            field(entry, "dst", str, name)
        if kind == "text":
            field(entry, "text", str, name)
        else:
            one["frames"] = field(entry, "frames", int, name)
            if one["frames"] < 1:
                raise Bad(f"{name}.frames is less than 1")
        if kind == "voice":
            payload = field(entry, "payload", str, name)
            if len(payload) != 32 * one["frames"] or not re.fullmatch("[0-9a-fA-F]*", payload):
                raise Bad(f"{name}.payload is not 16 bytes of hex for each frame")
        sent[number] = one
    carriers = []
    for entry, name in objects(plan, "carriers", "plan"):
        field(entry, "why", str, name)
        one = {"start": utc(entry, "start_utc", name), "start_utc": entry["start_utc"],
               "seconds": field(entry, "seconds", float, name),
               "gain": field(entry, "gain_db", float, name)}
        if one["seconds"] <= 0:
            raise Bad(f"{name}.seconds is not above 0")
        if any(one["start"] == other["start"] for other in carriers):
            raise Bad(f"{name}: another carrier has the same start")
        carriers.append(one)
    must_fail = field(plan, "must_fail", list, "plan") if "must_fail" in plan else []
    if not all(isinstance(entry, str) for entry in must_fail):
        raise Bad("plan.must_fail is not a list of names")
    if "wanted" in plan:
        raise Bad("plan.wanted is reserved, and this checker does not know it")
    return sent, carriers, must_fail


def read_report(report):
    found = {"pass": field(report, "pass", bool, "report"),
             "run": field(report, "run", str, "report"), "program": None, "must_fail": None}
    if "program" not in report or report["program"] is not None:
        found["program"] = field(report, "program", str, "report")
    if "must_fail" in report:
        found["must_fail"] = field(report, "must_fail", list, "report")
        if not all(isinstance(entry, str) for entry in found["must_fail"]):
            raise Bad("report.must_fail is not a list of names")
    found["checks"] = field(report, "checks", list, "report")
    if not found["checks"]:
        raise Bad("report.checks is empty")
    checks = []
    for entry, name in objects(report, "checks", "report"):
        passed = None
        if "pass" not in entry or entry["pass"] is not None:
            passed = field(entry, "pass", bool, name)
        checks.append((field(entry, "name", str, name), passed, field(entry, "detail", str, name)))
        if not checks[-1][0]:
            raise Bad(f"{name}.name is empty")
    found["checks"] = checks
    recording = field(report, "recording", dict, "report")
    found["start"] = utc(recording, "start_utc", "report.recording")
    for key, kind in (("seconds", float), ("clipped_share", float), ("lost_samples", int)):
        found[key] = field(recording, key, kind, "report.recording")
    if not 0 <= found["clipped_share"] <= 1 or found["lost_samples"] < 0:
        raise Bad("report.recording has an impossible clipped_share or lost_samples")
    if found["seconds"] > RECORDING_MAX_S:
        raise Bad(f"report.recording.seconds is more than {RECORDING_MAX_S:g}")
    found["transmissions"] = []
    for entry, name in objects(report, "transmissions", "report"):
        one = {"id": field(entry, "id", int, name), "pass": field(entry, "pass", bool, name),
               "failed": field(entry, "failed", list, name),
               "kind": field(entry, "kind", str, name), "decoders": None}
        # null is for one that was not found in a run with the wrong number, see compare().
        if "independent_decoders" not in entry or entry["independent_decoders"] is not None:
            one["decoders"] = field(entry, "independent_decoders", int, name)
        for key in ("start_s", "end_s"):
            # One that failed may not have been found at all.
            if not one["pass"] and key in entry and entry[key] is None:
                one[key] = None
            else:
                one[key] = field(entry, key, float, name)
        if (one["start_s"] is None) != (one["end_s"] is None):
            raise Bad(f"{name} has only one of its times")
        if one["start_s"] is not None and one["end_s"] <= one["start_s"]:
            raise Bad(f"{name}.end_s is not above start_s")
        found["transmissions"].append(one)
    found["carriers"] = []
    for entry, name in objects(report, "carriers", "report"):
        start = utc(entry, "start_utc", name)
        seen = field(entry, "seen", bool, name)
        times = []
        for key in ("start_s", "end_s"):
            if seen:
                times.append(field(entry, key, float, name))
            elif key not in entry or entry[key] is not None:
                raise Bad(f"{name}.{key} is not null, though the carrier was not seen")
        found["carriers"].append((start, seen, *(times or (None, None))))
    if "must_fail_met" in report:
        found["must_fail_met"] = None
        if report["must_fail_met"] is not None:
            found["must_fail_met"] = field(report, "must_fail_met", bool, "report")
    between = field(report, "between", dict, "report")
    found["between"] = field(between, "pass", bool, "report.between")
    found["signals"] = [
        {key: field(entry, key, float, name)
         for key in ("start_s", "end_s", "hz", "db_over_noise")}
        for entry, name in objects(between, "signals", "report.between")]
    not_seen = field(report, "not_seen", list, "report")
    if not all(isinstance(entry, str) for entry in not_seen):
        raise Bad("report.not_seen is not a list of texts")
    found["not_seen"] = not_seen
    decoders = field(report, "decoders", dict, "report")
    versions = decoders.get("versions")
    found["ran"] = field(decoders, "ran", bool, "report.decoders") if "ran" in decoders else True
    witnesses = [text for key, text in decoders.items() if key not in ("ran", "versions")]
    # Without versions only if they did not run.
    found["decoders"] = bool(witnesses) and isinstance(versions, list) and (
        bool(versions) == found["ran"]) and all(
        isinstance(text, str) and text.strip() for text in witnesses + versions)
    if "plan_sha256" in report:
        found["plan_sha256"] = field(report, "plan_sha256", str, "report")
    return found


def planned_seconds(one):
    if "frames" in one:
        return (one["frames"] + MORE_FRAMES[one["kind"]]) * FRAME_S
    return TEXT_MAX_S


def most_on_air(spans):
    """The most seconds on the air within any window."""
    edges = [start for start, _ in spans] + [start + long - AIR_WINDOW_S for start, long in spans]
    return max((sum(max(0.0, min(start + long, edge + AIR_WINDOW_S) - max(start, edge))
                    for start, long in spans) for edge in edges), default=0.0)


def longest_joined(spans):
    """The longest time on the air without a break, of (start, seconds)."""
    longest, first, last = 0.0, 0.0, -math.inf
    for start, long in sorted(spans):
        if start > last + SLACK_S:
            first = start
        last = max(last, start + long)
        longest = max(longest, last - first)
    return longest


def overlap(spans):
    """The name of one that overlaps another, of (start, end, name, is a carrier). Carriers
    may overlap each other."""
    ends = [-math.inf, -math.inf]  # of the transmissions and of the carriers so far
    for start, end, name, carrier in sorted(spans):
        if start < max(ends[:1] if carrier else ends) - SLACK_S:
            return name
        ends[carrier] = max(ends[carrier], end)
    return None


def check_plan(channel, sent, carriers):
    """Our own limits, as (name, why it failed or None)."""
    everything = list(sent.values()) + carriers
    loud = [one["gain"] for one in everything if one["gain"] > TX_MAX_GAIN_DB]
    weak = [one["gain"] for one in everything if one["gain"] < TX_MIN_GAIN_DB]
    gain = None
    if loud:
        gain = f"{max(loud):g} dB is above {TX_MAX_GAIN_DB:g} dB"
    elif weak:
        gain = f"{min(weak):g} dB is below {TX_MIN_GAIN_DB:g} dB"

    spans = [(one["start"], planned_seconds(one)) for one in sent.values()]
    spans += [(one["start"], one["seconds"]) for one in carriers]
    frames = max((one["frames"] + MORE_FRAMES[one["kind"]]
                  for one in sent.values() if "frames" in one), default=0)
    longest = longest_joined(spans)
    time = None
    if longest > TX_MAX_S + SLACK_S:
        time = f"{longest:g} s in one go is more than {TX_MAX_S:g} s"
    elif frames > MAX_FRAMES:
        time = f"{frames} frames in one go are more than {MAX_FRAMES}"

    # Counted high: each voice or test transmission as long as it may be.
    air = most_on_air(
        [(one["start"], planned_seconds(one) + (LENGTH_OFF_S if "frames" in one else 0))
         for one in sent.values()] + [(one["start"], one["seconds"]) for one in carriers])
    crossed = overlap(
        [(one["start"], one["start"] + planned_seconds(one), f"transmission {number}", False)
         for number, one in sent.items()]
        + [(one["start"], one["start"] + one["seconds"], f"the carrier of {one['start_utc']}",
            True) for one in carriers])
    return [
        ("plan channel", None if channel in CHANNELS_HZ else
         f"{channel} Hz is not a channel of the transmitter"),
        ("plan gain", gain),
        ("plan transmission time", time),
        ("plan time on air",
         f"{air:g} s on the air within {AIR_WINDOW_S:g} s is more than {AIR_MAX_S:g} s"
         if air > AIR_MAX_S + SLACK_S else None),
        ("plan overlap", f"{crossed} overlaps another" if crossed else None)]


def check_carriers(carriers, found):
    """What the report says of the carriers, as (name, why it failed or None)."""
    planned = sorted(one["start"] for one in carriers)
    listed = None
    if sorted(entry[0] for entry in found["carriers"]) != planned:
        listed = f"{len(planned)} planned, {len(found['carriers'])} listed, or with other starts"
    wrong = []
    for start, seen, begin, end in found["carriers"]:
        one = next((one for one in carriers if one["start"] == start), None)
        if seen and one and not (
                0 <= begin < end <= found["seconds"]
                and abs(found["start"] + begin - one["start"]) <= START_OFF_S + SLACK_S
                and abs(end - begin - one["seconds"]) <= CARRIER_OFF_S + SLACK_S):
            wrong.append(f"the one of {one['start_utc']} is seen at {begin:g} to {end:g} s")
    unseen = {entry[0] for entry in found["carriers"] if not entry[1]}
    loud = [one["start_utc"] for one in carriers
            if one["gain"] > UNSEEN_MAX_GAIN_DB and one["start"] in unseen]
    return [
        ("carriers listed", listed),
        ("carrier times", "; ".join(wrong[:5]) or None),
        ("loud carriers seen", f"not seen, though above {UNSEEN_MAX_GAIN_DB:g} dB: the one of "
         + ", ".join(loud[:5]) if loud else None)]


def check_run(sent, carriers, found):
    """What the report says of the run, as (name, why it failed or None)."""
    results = []
    ids = [one["id"] for one in found["transmissions"]]
    wrong = []
    for what, numbers in (("missing", set(sent) - set(ids)), ("unknown", set(ids) - set(sent)),
                          ("doubled", {n for n in ids if ids.count(n) > 1})):
        if numbers:
            wrong.append(f"{what}: " + ", ".join(map(str, sorted(numbers)[:10])))
    results.append(("transmission ids", "; ".join(wrong) or None))

    starts, lengths, outside = [], [], []
    for one in found["transmissions"]:
        number, start, end = one["id"], one["start_s"], one["end_s"]
        if number not in sent or start is None or end is None:
            continue
        plan = sent[number]
        off = found["start"] + start - plan["start"]
        if abs(off) > START_OFF_S + SLACK_S:
            starts.append(f"{number} is {off:+.2f} s off")
        least, most = TEXT_MIN_S, TEXT_MAX_S
        if "frames" in plan:
            least = planned_seconds(plan) - LENGTH_OFF_S
            most = planned_seconds(plan) + LENGTH_OFF_S
        if not least - SLACK_S <= end - start <= most + SLACK_S:
            lengths.append(f"{number} lasts {end - start:.3f} s, not {least:g} to {most:g} s")
        if start < 0 or end > found["seconds"]:
            outside.append(number)
    results.append(("starts", "; ".join(starts[:5]) or None))
    results.append(("lengths", "; ".join(lengths[:5]) or None))
    kinds = [one["id"] for one in found["transmissions"]
             if one["id"] in sent and one["kind"] != sent[one["id"]]["kind"]]
    results.append(("kinds as planned",
                    f"{kinds[0]} is reported as another kind" if kinds else None))
    # One that was not found has none, which a wrong number accounts for.
    silent = [one["id"] for one in found["transmissions"]
              if not one["lost"] and one["decoders"] < 1]
    results.append(("each decoded",
                    f"no independent decoder for {silent[0]}" if silent else None))
    crossed = overlap(
        [(one["start_s"], one["end_s"], f"transmission {one['id']}", False)
         for one in found["transmissions"]
         if one["start_s"] is not None and one["end_s"] is not None]
        + [(begin, end, "a carrier", True)
           for _, seen, begin, end in found["carriers"] if seen])
    results.append(("report overlap", f"{crossed} overlaps another" if crossed else None))

    seconds = found["seconds"]
    results.append(("recording has a length", None if seconds > 0 else "nothing was recorded"))
    results.append(("recording not clipped",
                    f"clipped share {found['clipped_share']:g}"
                    if found["clipped_share"] > 0 else None))
    results.append(("recording lost nothing",
                    f"{found['lost_samples']} samples lost" if found["lost_samples"] else None))

    spans = [(one["start"], planned_seconds(one)) for one in sent.values()]
    spans += [(one["start"], one["seconds"]) for one in carriers]
    first = min((start for start, _ in spans), default=None)
    last = max((start + long for start, long in spans), default=None)
    ends = [found["start"] + one["end_s"] for one in found["transmissions"]
            if one["end_s"] is not None]
    end = found["start"] + seconds
    why = None
    if outside:
        why = f"transmission {outside[0]} is reported outside the recording"
    elif first is None:
        # Nothing planned: still more than the two margins, so that it heard something.
        if seconds < 2 * MARGIN_S:
            why = f"{seconds:g} s is less than {2 * MARGIN_S:g} s"
    elif found["start"] > first - MARGIN_S + SLACK_S:
        why = f"it began less than {MARGIN_S:g} s before the first planned event, or after it"
    elif end < max([last, *ends]) + MARGIN_S - SLACK_S:
        why = f"it ended less than {MARGIN_S:g} s after the last transmission, or before its end"
    results.append(("recording covers the plan", why))
    return results


def compare(plan_data, plan, report):
    """The lines to print, and whether everything passed."""
    sent, carriers, must_fail = read_plan(plan)
    found = read_report(report)
    if must_fail and found.get("must_fail_met") is None:
        raise Bad("report.must_fail_met is missing or null, though the plan has must_fail")
    kinds = {one["kind"] for one in sent.values()}
    lines, bad, expected, unjudged = [], [], [], []

    def say(name, why, note=""):
        if why is None:
            lines.append(f"ok      {clean(name)}{note}")
        else:
            lines.append(f"FAILED  {clean(name)}: {why}")
            bad.append(name)

    def judge(name, why, excused):
        if why is not None and excused:
            expected.append(name)
            say(name, None, f": failed, as the plan says it must ({why})")
        else:
            say(name, why)

    for name, why in check_plan(plan["channel_hz"], sent, carriers):
        say(name, why)
    if "plan_sha256" in found:
        same = found["plan_sha256"].lower() == hashlib.sha256(plan_data).hexdigest()
        say("same plan", None if same else "the report was made with another plan file")

    wrong = [what for what, same in (
        ("run", found["run"] == plan["run"]),
        ("program", found["program"] in (None, plan["program"])),
        ("must_fail", found["must_fail"] is None or set(found["must_fail"]) == set(must_fail)))
        if not same]
    say("same run", f"the report has another {', '.join(wrong)}" if wrong else None)

    # The checks for which "not judged" does not do.
    needed = set(ALWAYS_JUDGED)
    if sent:
        needed.update(JUDGED_IF_SENT)
    needed.update(name for name, which in JUDGED_IF_KIND.items() if kinds.intersection(which))
    if any("frames" in one and planned_seconds(one) >= SIGNAL_MIN_S for one in sent.values()):
        needed.update(SIGNAL_CHECKS)
    passes = {name: passed for name, passed, _ in found["checks"]}
    # With the wrong number, as a plan may expect, the receiver cannot judge what follows.
    miscounted = ("number_of_transmissions" in must_fail
                  and passes.get("number_of_transmissions") is False)
    if miscounted:
        needed.difference_update(NEEDS_EACH)
    # Those that the receiver then reports as not found.
    for one in found["transmissions"]:
        one["lost"] = (miscounted and not one["pass"] and one["start_s"] is None
                       and one["failed"] == ["number_of_transmissions"])
    lost = any(one["lost"] for one in found["transmissions"])
    if any(one["decoders"] is None and not one["lost"] for one in found["transmissions"]):
        raise Bad("report.transmissions: independent_decoders is null, though it was judged")

    names = [entry[0] for entry in found["checks"]]
    ours = [name for name in names if name in (*TWINS, *MUST_PASS)
            or re.fullmatch(r"transmission -?\d+", name)]
    failed, false = set(NAMES) - set(names), set()
    for name, passed, detail in found["checks"]:
        if passed is None:
            unjudged.append(name)
            if name in needed or name not in (*NAMES, *MORE_NAMES):
                failed.add(name)
            if name in must_fail:
                say(name, "not judged, but the plan says it must fail")
            elif name in failed:
                say(name, f"not judged, which does not do here: {clean(detail)}")
        elif not passed:
            failed.add(name)
            false.add(name)
            judge(name, clean(detail) or "failed", name in must_fail)
        elif name in must_fail:
            say(name, "passed, but the plan says it must fail")
        else:
            say(name, None)
    for name in NAMES:
        if name not in names:
            say(name, "the report lacks this check")

    wrong = []
    parts = (not failed and all(one["pass"] for one in found["transmissions"])
             and found["between"])
    if found["pass"] != parts:
        wrong.append(f"pass is {str(found['pass']).lower()} but its parts say otherwise")
    met = false == set(must_fail)
    if found.get("must_fail_met") not in (None, met):
        wrong.append(f"must_fail_met is {str(not met).lower()} but our count says otherwise")
    if any(one["pass"] and one["failed"] for one in found["transmissions"]):
        wrong.append("a transmission passes and lists failures")
    unplanned = passes.get("nothing_unplanned")
    if found["between"] == bool(found["signals"]) or (
            unplanned is not None and unplanned != found["between"]):
        wrong.append("nothing_unplanned, between and its signals do not go together")
    if not all(0 <= one["start_s"] < one["end_s"] <= found["seconds"]
               for one in found["signals"]):
        wrong.append("a signal ends before it starts, or is outside the recording")
    complete = (sorted(one["id"] for one in found["transmissions"]) == sorted(sent)
                and all(None not in (one["start_s"], one["end_s"])
                        for one in found["transmissions"]))
    if passes.get("number_of_transmissions") is False and complete:
        wrong.append("number_of_transmissions is false, but each planned one is there")
    if any(one["lost"] and one["decoders"] for one in found["transmissions"]):
        wrong.append("a transmission was not found, but decoded")
    absent = miscounted and set(sent) - {one["id"] for one in found["transmissions"]}
    if (lost or absent) and any(passes.get(name) is True for name in NEEDS_EACH):
        wrong.append("a transmission was not found, but what depends on it passes")
    for name in ("contents_whole", "sender_right", "end_marker"):
        if (passes.get(name) is False and passes.get("number_of_transmissions") is not False
                and not any(name in one["failed"] for one in found["transmissions"])):
            wrong.append(f"{name} is false, but no transmission names it")
    reasons = [entry.split(": ", 1) for entry in found["not_seen"] if ": " in entry]
    given = {name for name, reason in reasons if reason.strip()}
    silent = [name for name in unjudged if name not in given]
    if silent:
        wrong.append(f"{clean(silent[0])} is not judged and not_seen gives no reason")
    if len(set(names)) != len(names):
        wrong.append("a check is there twice")
    if ours:
        wrong.append(f"a check has the name of one of ours: {clean(ours[0])}")
    say("report agrees with itself", "; ".join(wrong) or None)
    say("decoder named", None if found["decoders"] else
        "decoders does not name a witness and the versions")
    if not found["ran"]:
        used = any(one["decoders"] for one in found["transmissions"]) or any(
            passes.get(name) is not None for name in DECODED)
        say("decoders ran", "not, but the report says what they found" if used else
            None if miscounted or not sent else "not, though something was sent")
    for name, why in check_carriers(carriers, found):
        say(name, why)

    for one in found["transmissions"]:
        why, excused = None, False
        if not one["pass"]:
            # Each entry is the name of a check. All of them have to be expected.
            listed = [entry for entry in one["failed"] if isinstance(entry, str)]
            why = clean(", ".join(listed[:10])) or "failed"
            excused = (bool(listed) and len(listed) == len(one["failed"])
                       and set(listed) <= set(must_fail)
                       and (None not in (one["start_s"], one["end_s"])
                            or "number_of_transmissions" in must_fail))
        judge(f"transmission {one['id']}", why, excused)

    why = None
    if not found["between"] or found["signals"]:
        why = "; ".join(
            f"{s['start_s']:.3f} to {s['end_s']:.3f} s at {s['hz'] / 1e6:.4f} MHz, "
            f"{s['db_over_noise']:g} dB over noise" for s in found["signals"][:3]) or "failed"
    judge("between", why, TWINS["between"] in must_fail)
    for name, why in check_run(sent, carriers, found):
        judge(name, why, TWINS.get(name) in must_fail)

    for name in dict.fromkeys(must_fail):
        if name not in (*NAMES, *names) or name in (*TWINS, *MUST_PASS):
            say("must_fail", f"{clean(name)} is not a check of the report")

    if "plan_sha256" not in found:
        unjudged.append("same plan")
    unjudged += [name for name in MORE_NAMES if name not in names]
    lines += [f"not judged: {clean(name)}" for name in unjudged]
    lines += [f"not judged: {clean(entry)}" for entry in found["not_seen"]]
    if bad:
        lines.append(f"verdict: FAILED, {len(bad)} of the lines above")
    elif expected:
        lines.append(f"verdict: ok, a known-bad recording: {len(expected)} checks failed "
                     "as they had to")
    else:
        lines.append("verdict: ok")
    return lines, not bad


def verdict(plan_data, report_data):
    """The lines to print and the exit code, for the content of the two files."""
    try:
        plan = parse(plan_data, "plan")
        report = parse(report_data, "report")
        lines, passed = compare(plan_data, plan, report)
    except Bad as why:
        return [f"FAILED  reading the files: {clean(str(why))}", "verdict: FAILED"], 2
    return lines, 0 if passed else 1


def read(path):
    try:
        # Not to wait for a pipe that nobody writes to.
        with open(os.open(path, os.O_RDONLY | os.O_NONBLOCK), "rb") as file:
            if not stat.S_ISREG(os.fstat(file.fileno()).st_mode):
                raise Bad(f"{path} is not a file")
            return file.read(MAX_BYTES + 1)
    except (OSError, ValueError) as why:
        raise Bad(f"cannot read {path}: {getattr(why, 'strerror', why)}") from None


def main(arguments):
    if len(arguments) != 2:
        print(USAGE, file=sys.stderr)
        return 2
    try:
        lines, code = verdict(read(arguments[0]), read(arguments[1]))
    except Bad as why:
        lines, code = [f"FAILED  reading the files: {clean(str(why))}", "verdict: FAILED"], 2
    except Exception as why:  # a fault of ours must not look like a pass or a traceback
        lines = [f"FAILED  the checker itself: {clean(repr(why))}", "verdict: FAILED"]
        code = 2
    print("\n".join(lines))
    return code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
