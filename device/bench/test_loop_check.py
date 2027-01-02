#!/usr/bin/env python3
"""Tests of loop_check.py with made-up runs. They need no radio and no network."""

import copy
import hashlib
import json
import math
import os
import random
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
import loop_check  # noqa: E402

HERE = Path(__file__).resolve().parent


def good():
    """A plan and the report of a run where all went well."""
    plan = {
        "format": 1, "run": "example", "program": "0000000", "channel_hz": 441150000,
        "transmissions": [
            {"id": 1, "kind": "voice", "start_utc": "2000-01-01T12:00:10.2Z", "gain_db": -40,
             "src": "N0CALL", "dst": "@ALL", "frames": 25, "payload": "5a" * 400},
            {"id": 2, "kind": "text", "start_utc": "2000-01-01T12:00:20Z", "gain_db": -40,
             "src": "N0CALL", "dst": "@ALL", "text": "hello"},
            {"id": 3, "kind": "bert", "start_utc": "2000-01-01T12:00:30Z", "gain_db": -40,
             "frames": 1500}],
        "carriers": [{"start_utc": "2000-01-01T12:00:05Z", "seconds": 0.8, "gain_db": -89.75,
                      "why": "watchdog check"}]}
    report = {
        "format": 1, "run": "example", "program": None, "pass": True, "must_fail": [],
        "must_fail_met": None, "checked_utc": "2000-01-01T13:00:00.000Z",
        "checks": [{"name": name, "pass": True, "detail": "fine"} for name in loop_check.NAMES],
        "carriers": [{"start_utc": "2000-01-01T12:00:05Z", "seen": False, "start_s": None,
                      "end_s": None}],
        "rows": [], "quality": [],
        "transmissions": [
            {"id": 1, "kind": "voice", "start_s": 10.3, "end_s": 11.42, "pass": True, "failed": [],
             "offset_hz": -200.5, "independent_decoders": 2},
            {"id": 2, "kind": "text", "start_s": 20.1, "end_s": 20.26, "pass": True, "failed": [],
             "offset_hz": -200.5, "independent_decoders": 2},
            {"id": 3, "kind": "bert", "start_s": 30.1, "end_s": 90.18, "pass": True, "failed": [],
             "offset_hz": -200.5, "independent_decoders": 2}],
        "between": {"pass": True, "signals": []},
        "recording": {"start_utc": "2000-01-01T12:00:00Z", "seconds": 100.0,
                      "clipped_share": 0.0, "lost_samples": 0, "sha256": "0" * 64,
                      "rx_settings": {"rate_read_back": 960000}},
        "not_seen": ["within 15 kHz of 440.750 MHz during a transmission"],
        "decoders": {"witness 1": "a decoder", "witness 2": "another",
                     "versions": ["a decoder 0000000", "another 1111111"]}}
    return plan, report


def check(report, name, passed):
    """Sets one of the report's checks."""
    report["checks"][loop_check.NAMES.index(name)]["pass"] = passed
    if passed is None:
        report["not_seen"].append(f"{name}: a reason")
    if passed is False:
        report["pass"] = False


def burst(report):
    """A signal that nobody ordered."""
    check(report, "nothing_unplanned", False)
    report["between"] = {"pass": False, "signals": [
        {"start_s": 95.0, "end_s": 95.011, "hz": 441246000, "db_over_noise": 57}]}


def judge(plan, report):
    return loop_check.verdict(json.dumps(plan).encode(), json.dumps(report).encode())


class Runs(unittest.TestCase):
    def assertVerdict(self, plan, report, code, *failed):
        """The exit code, and the names on the FAILED lines."""
        lines, got = judge(plan, report)
        names = [line[8:].split(":")[0] for line in lines if line.startswith("FAILED")]
        self.assertEqual((got, sorted(names)), (code, sorted(failed)), "\n".join(lines))
        self.assertTrue(lines[-1].startswith("verdict: ok" if code == 0 else "verdict: FAILED"))
        return lines

    def test_a_good_run(self):
        lines = self.assertVerdict(*good(), 0)
        self.assertIn("not judged: within 15 kHz of 440.750 MHz during a transmission", lines)

    def test_an_unordered_burst(self):
        plan, report = good()
        burst(report)
        self.assertVerdict(plan, report, 1, "between", "nothing_unplanned")

    def test_a_burst_that_has_to_be_found(self):
        plan, report = good()
        burst(report)
        check(report, "receiver_not_overloaded", False)
        report["recording"]["clipped_share"] = 0.001
        plan["must_fail"] = ["nothing_unplanned", "receiver_not_overloaded"]
        report["must_fail"] = plan["must_fail"][::-1]
        report["must_fail_met"] = True
        lines = self.assertVerdict(plan, report, 0)
        self.assertIn("known-bad", lines[-1])

    def test_a_clipped_recording(self):
        plan, report = good()
        report["recording"]["clipped_share"] = 0.02
        self.assertVerdict(plan, report, 1, "recording not clipped")

    def test_a_recording_that_ended_early(self):
        plan, report = good()
        report["recording"]["seconds"] = 91.0
        self.assertVerdict(plan, report, 1, "recording covers the plan")

    def test_a_recording_that_began_late(self):
        plan, report = good()
        for side in (plan, report):
            side["carriers"][0]["start_utc"] = "2000-01-01T12:00:01Z"
        self.assertVerdict(plan, report, 1, "recording covers the plan")

    def test_lost_samples(self):
        plan, report = good()
        report["recording"]["lost_samples"] = 1
        self.assertVerdict(plan, report, 1, "recording lost nothing")

    def test_a_missing_transmission(self):
        plan, report = good()
        del report["transmissions"][1]
        self.assertVerdict(plan, report, 1, "transmission ids")

    def test_doubled_and_unknown_transmissions(self):
        plan, report = good()
        report["transmissions"].append(report["transmissions"][0])
        self.assertVerdict(plan, report, 1, "report overlap", "transmission ids")
        plan, report = good()
        report["transmissions"][0]["id"] = 9
        self.assertVerdict(plan, report, 1, "transmission ids")

    def test_a_wrong_start_and_a_wrong_length(self):
        plan, report = good()
        report["transmissions"][0].update(start_s=11.8, end_s=12.92)
        self.assertVerdict(plan, report, 1, "starts")
        for end in [11.36, 11.48]:
            plan, report = good()
            report["transmissions"][0]["end_s"] = end
            self.assertVerdict(plan, report, 1, "lengths")

    def test_a_transmission_that_failed(self):
        plan, report = good()
        report["transmissions"][0].update(start_s=None, end_s=None, failed=["contents_whole"])
        report["transmissions"][0]["pass"] = report["pass"] = False
        self.assertVerdict(plan, report, 1, "transmission 1")
        check(report, "contents_whole", False)
        plan["must_fail"] = report["must_fail"] = ["contents_whole"]
        report["must_fail_met"] = True
        # Not found at all: then the number has to be expected to be wrong, too.
        self.assertVerdict(plan, report, 1, "transmission 1")
        report["transmissions"][0].update(start_s=10.3, end_s=11.42)
        self.assertVerdict(plan, report, 0)
        report["transmissions"][0].update(start_s=None, end_s=None)
        check(report, "number_of_transmissions", False)
        plan["must_fail"] = report["must_fail"] = ["contents_whole", "number_of_transmissions"]
        self.assertVerdict(plan, report, 0)
        for failed in [[], ["not found"], ["contents_whole", "sender_right"],
                       ["contents_whole", 1]]:
            report["transmissions"][0]["failed"] = failed
            self.assertVerdict(plan, report, 1, "transmission 1")

    def test_a_check_that_has_to_fail_and_passed(self):
        plan, report = good()
        plan["must_fail"] = report["must_fail"] = ["nothing_unplanned"]
        report["must_fail_met"] = False
        self.assertVerdict(plan, report, 1, "nothing_unplanned")
        report["must_fail_met"] = True
        self.assertVerdict(plan, report, 1, "nothing_unplanned", "report agrees with itself")

    def test_must_fail_met_against_our_count(self):
        plan, report = good()
        burst(report)
        plan["must_fail"] = report["must_fail"] = ["nothing_unplanned"]
        report["must_fail_met"] = False
        self.assertVerdict(plan, report, 1, "report agrees with itself")
        del report["must_fail_met"]
        self.assertEqual(judge(plan, report)[1], 2)

    def test_a_check_that_has_to_fail_and_does_not_exist(self):
        plan, report = good()
        report["must_fail_met"] = False
        for name in ["nothing at all", "plan gain", "starts"]:
            plan["must_fail"] = report["must_fail"] = [name]
            self.assertVerdict(plan, report, 1, "must_fail")

    def test_a_check_that_is_missing_or_not_judged(self):
        for name in loop_check.NAMES:
            plan, report = good()
            del report["checks"][loop_check.NAMES.index(name)]
            report["pass"] = False
            self.assertVerdict(plan, report, 1, name)
            plan, report = good()
            check(report, name, None)
            # Only this one may be not judged when all three kinds are sent.
            if name == "receiver_branches_equal":
                lines = self.assertVerdict(plan, report, 0)
            else:
                report["pass"] = False
                lines = self.assertVerdict(plan, report, 1, name)
            self.assertIn(f"not judged: {name}", lines)
        plan, report = good()
        report["checks"].append({"name": "new_one", "pass": None, "detail": ""})
        report["not_seen"].append("new_one: a reason")
        report["pass"] = False
        self.assertVerdict(plan, report, 1, "new_one")

    def test_the_image_may_be_missing_or_not_judged(self):
        def run(passed):
            plan, report = good()
            report["checks"].append({"name": "image", "pass": passed, "detail": "-35.2 dB"})
            report["pass"] = passed is not False
            return plan, report

        self.assertIn("ok      image", self.assertVerdict(*run(True), 0))
        self.assertVerdict(*run(False), 1, "image")
        plan, report = run(None)
        self.assertVerdict(plan, report, 1, "report agrees with itself")
        report["not_seen"].append("image: the noise is above the limit")
        self.assertIn("not judged: image", self.assertVerdict(plan, report, 0))
        # A plan may expect it to fail. Then neither null nor a missing one does.
        plan, report = run(False)
        plan["must_fail"] = report["must_fail"] = ["image"]
        report["must_fail_met"] = True
        self.assertVerdict(plan, report, 0)
        report["checks"][-1]["pass"] = None
        report["not_seen"].append("image: a reason")
        report.update({"pass": True, "must_fail_met": False})
        self.assertVerdict(plan, report, 1, "image")
        del report["checks"][-1]
        self.assertVerdict(plan, report, 1, "must_fail")
        # Nobody knows it of a transmission that was not found.
        plan, report = self.miscounted()
        report["checks"].append({"name": "image", "pass": True, "detail": ""})
        self.assertVerdict(plan, report, 1, "report agrees with itself")
        report["transmissions"] = []
        self.assertVerdict(plan, report, 1, "report agrees with itself")
        # That it is missing is said.
        self.assertIn("not judged: image", self.assertVerdict(*good(), 0))

    def test_the_signal_is_judged_from_three_seconds(self):
        for frames, needed in [(71, False), (72, True)]:
            plan, report = good()
            plan["transmissions"][0].update(frames=frames, payload="5a" * 16 * frames)
            report["transmissions"][0]["end_s"] = 10.3 + (frames + 3) * 0.04
            del plan["transmissions"][2], report["transmissions"][2]
            for name in loop_check.SIGNAL_CHECKS:
                check(report, name, None)
            report["pass"] = not needed
            self.assertVerdict(plan, report, int(needed),
                               *loop_check.SIGNAL_CHECKS if needed else [])

    def test_not_judged_never_does_what_a_plan_expects(self):
        for name in ["receiver_not_overloaded", "contents_whole", "receiver_branches_equal"]:
            plan, report = good()
            check(report, name, None)
            plan["must_fail"] = report["must_fail"] = [name]
            report["must_fail_met"] = False
            report["pass"] = name == "receiver_branches_equal"
            self.assertVerdict(plan, report, 1, name)
            report["must_fail_met"] = True
            self.assertVerdict(plan, report, 1, name, "report agrees with itself")

    def test_each_check_not_judged_needs_its_own_reason(self):
        plan, report = good()
        del plan["transmissions"][2], report["transmissions"][2]
        check(report, "deviation", None)
        check(report, "symbol_rate", None)
        self.assertVerdict(plan, report, 0)
        for entry in ["deviation: a reason", "deviation: a reason, symbol_rate: too",
                      "symbol_rate a reason", "symbol_rate: ", "symbol_rate:  "]:
            report["not_seen"] = ["deviation: a reason", entry]
            self.assertVerdict(plan, report, 1, "report agrees with itself")

    def test_sender_and_end_marker_by_what_is_planned(self):
        both = ["end_marker", "sender_right"]
        for kinds, failed in [(["bert"], []), (["text"], ["sender_right"]),
                              (["bert", "text"], ["sender_right"]), (["voice"], both),
                              (["bert", "voice"], both)]:
            plan, report = good()
            keep = {one["id"] for one in plan["transmissions"] if one["kind"] in kinds}
            for side in (plan, report):
                side["transmissions"] = [t for t in side["transmissions"] if t["id"] in keep]
            if "bert" in kinds and len(kinds) == 1:
                for name in loop_check.SIGNAL_CHECKS:
                    check(report, name, True)
            for name in both:
                check(report, name, None)
            report["pass"] = not failed
            self.assertVerdict(plan, report, 1 if failed else 0, *failed)

    def test_the_shape_of_decoders(self):
        for decoders in [{}, {"witness 1": "a"}, {"versions": ["1"]},
                         {"witness 1": "a", "versions": []}, {"witness 1": "a", "versions": "1"},
                         {"witness 1": "a", "versions": [""]}, {"witness 1": "a", "versions": [1]},
                         {"witness 1": " ", "versions": ["1"]},
                         {"witness 1": ["a"], "versions": ["1"]}]:
            plan, report = good()
            report["decoders"] = decoders
            self.assertVerdict(plan, report, 1, "decoder named")

    def test_only_a_weak_carrier_may_go_unseen(self):
        for gain, code in [(-89.75, 0), (-60, 0), (-59.75, 1), (-40, 1)]:
            plan, report = good()
            plan["carriers"][0]["gain_db"] = gain
            lines = self.assertVerdict(plan, report, code,
                                       *["loud carriers seen"] if code else [])
            self.assertEqual("2000-01-01T12:00:05Z" in "\n".join(lines), bool(code))
            report["carriers"][0].update(seen=True, start_s=5.0, end_s=5.8)
            self.assertVerdict(plan, report, 0)

    def test_must_fail_met_is_null_only_without_must_fail(self):
        plan, report = good()
        plan["must_fail"] = []
        self.assertVerdict(plan, report, 0)
        burst(report)
        plan["must_fail"] = report["must_fail"] = ["nothing_unplanned"]
        self.assertEqual(judge(plan, report)[1], 2)
        report["must_fail_met"] = True
        self.assertVerdict(plan, report, 0)

    def test_pass_is_only_true_false_or_null(self):
        for value in [1.0, 0.0, 1, 0, "true"]:
            for place in ["checks", "transmissions", "between", None]:
                plan, report = good()
                where = report if place is None else report[place]
                (where[0] if isinstance(where, list) else where)["pass"] = value
                self.assertEqual(judge(plan, report)[1], 2, (place, value))
        plan, report = good()
        del report["checks"][0]["pass"]
        self.assertEqual(judge(plan, report)[1], 2)

    def test_an_unknown_check_and_the_carriers(self):
        plan, report = good()
        report["checks"].append({"name": "new_one", "pass": False, "detail": "bad"})
        report["pass"] = False
        self.assertVerdict(plan, report, 1, "new_one")
        plan, report = good()
        report["carriers"] = []
        self.assertVerdict(plan, report, 1, "carriers listed")
        plan, report = good()
        report["carriers"][0].update(seen=True, start_s=5.0, end_s=5.8)
        self.assertVerdict(plan, report, 0)
        report["carriers"] *= 2
        self.assertVerdict(plan, report, 1, "carriers listed")

    def test_a_pass_that_the_parts_deny(self):
        plan, report = good()
        check(report, "deviation", False)
        report["pass"] = True
        self.assertVerdict(plan, report, 1, "deviation", "report agrees with itself")
        plan, report = good()
        report["pass"] = False
        self.assertVerdict(plan, report, 1, "report agrees with itself")

    def test_signals_although_between_passes(self):
        plan, report = good()
        burst(report)
        report["pass"] = report["between"]["pass"] = True
        check(report, "nothing_unplanned", True)
        self.assertVerdict(plan, report, 1, "between", "report agrees with itself")

    def test_no_decoder_and_another_plan(self):
        plan, report = good()
        report["decoders"] = {}
        self.assertVerdict(plan, report, 1, "decoder named")
        plan, report = good()
        report["plan_sha256"] = hashlib.sha256(json.dumps(plan).encode()).hexdigest()
        self.assertVerdict(plan, report, 0)
        report["plan_sha256"] = "0" * 64
        self.assertVerdict(plan, report, 1, "same plan")

    def test_nothing_planned(self):
        plan, report = good()
        plan.update(transmissions=[], carriers=[])
        report.update(transmissions=[], carriers=[])
        for name in (*loop_check.JUDGED_IF_SENT, *loop_check.JUDGED_IF_KIND,
                     *loop_check.SIGNAL_CHECKS, "receiver_branches_equal"):
            check(report, name, None)
        self.assertVerdict(plan, report, 0)
        for name in loop_check.ALWAYS_JUDGED:
            check(report, name, None)
            report["pass"] = False
            self.assertVerdict(plan, report, 1, name)
            check(report, name, True)
            report["pass"] = True
        for seconds, failed in [(0, ["recording covers the plan", "recording has a length"]),
                                (1, ["recording covers the plan"])]:
            report["recording"]["seconds"] = seconds
            self.assertVerdict(plan, report, 1, *failed)
        report["recording"]["seconds"] = 100
        report["transmissions"] = good()[1]["transmissions"][:1]
        self.assertVerdict(plan, report, 1, "transmission ids")

    def assertPlan(self, plan, name, over):
        """Whether the plan fails this check of ours. The report is beside the point."""
        lines = judge(plan, good()[1])[0]
        self.assertEqual(any(line.startswith(f"FAILED  {name}:") for line in lines), over,
                         "\n".join(lines))

    def test_plans_above_our_limits(self):
        plan = good()[0]
        plan["channel_hz"] = 441000000
        self.assertPlan(plan, "plan channel", True)
        for gain, over in [(-19.75, True), (-20, False), (-89.75, False), (-90, True)]:
            for where in ["carriers", "transmissions"]:
                plan = good()[0]
                plan[where][0]["gain_db"] = gain
                self.assertPlan(plan, "plan gain", over)
        for kind, frames, over in [("bert", 4497, False), ("bert", 4498, True),
                                   ("voice", 4496, False), ("voice", 4497, True)]:
            plan = good()[0]
            plan["transmissions"] = [plan["transmissions"][0 if kind == "voice" else 2]]
            plan["transmissions"][0].update(frames=frames)
            if kind == "voice":
                plan["transmissions"][0]["payload"] = "5a" * 16 * frames
            self.assertPlan(plan, "plan transmission time", over)
        plan = good()[0]
        plan["carriers"][0].update(start_utc="2000-01-01T13:00:00Z", seconds=181)
        self.assertIn("FAILED  plan transmission time: 181 s in one go is more than 180 s",
                      judge(plan, good()[1])[0])

    def carriers(self, *starts, seconds=180):
        return [{"start_utc": f"2000-01-01T13:{t // 60:02}:{t % 60:02}Z", "seconds": seconds,
                 "gain_db": -40, "why": "x"} for t in starts]

    def test_carriers_that_touch_or_overlap_are_one(self):
        for second, over in [(100, True), (179, True), (180, True), (181, False)]:
            plan = good()[0]
            plan["carriers"] = self.carriers(0, second, seconds=100 if second == 100 else 180)
            self.assertPlan(plan, "plan transmission time", over)

    def test_a_transmission_and_a_carrier_that_touch_are_one(self):
        plan = good()[0]
        # 179 s of carrier, and then at once 1500 frames of a bit error test.
        plan.update(transmissions=plan["transmissions"][2:],
                    carriers=self.carriers(0, seconds=179))
        plan["transmissions"][0]["start_utc"] = "2000-01-01T13:02:59Z"
        self.assertPlan(plan, "plan transmission time", True)

    def test_two_carriers_with_the_same_start(self):
        plan, report = good()
        plan["carriers"] *= 2
        report["carriers"] *= 2
        self.assertEqual(judge(plan, report)[1], 2)
        plan["carriers"][1] = dict(plan["carriers"][0], start_utc="2000-01-01T12:00:05.0Z")
        self.assertEqual(judge(plan, report)[1], 2)

    def test_the_times_of_a_signal(self):
        def run(start, end):
            plan, report = good()
            burst(report)
            report["between"]["signals"][0].update(start_s=start, end_s=end)
            plan["must_fail"] = report["must_fail"] = ["nothing_unplanned"]
            report["must_fail_met"] = True
            return plan, report

        # The second is during a transmission, which is fine.
        for start, end in [(95, 95.1), (10.5, 10.6), (0, 100)]:
            self.assertVerdict(*run(start, end), 0)
        for start, end in [(95, 95), (95.1, 95), (-0.1, 1), (99, 100.1), (200, 201)]:
            self.assertVerdict(*run(start, end), 1, "report agrees with itself")

    def test_a_transmission_ends_after_it_starts(self):
        for end in [10.3, 10.2]:
            plan, report = good()
            report["transmissions"][0]["end_s"] = end
            self.assertEqual(judge(plan, report)[1], 2)

    def test_a_false_check_needs_its_evidence(self):
        plan, report = good()
        check(report, "number_of_transmissions", False)
        self.assertVerdict(plan, report, 1, "number_of_transmissions",
                           "report agrees with itself")
        for name in ["contents_whole", "sender_right", "end_marker"]:
            plan, report = good()
            check(report, name, False)
            self.assertVerdict(plan, report, 1, name, "report agrees with itself")
            report["transmissions"][0].update({"pass": False, "failed": [name]})
            self.assertVerdict(plan, report, 1, name, "transmission 1")
            report["transmissions"][0].update({"pass": True, "failed": []})
            check(report, "number_of_transmissions", False)
            del report["transmissions"][1]
            self.assertVerdict(plan, report, 1, name, "number_of_transmissions",
                               "transmission ids")

    # Written out, so that the checker cannot lose one unseen.
    EACH = ("times_as_planned", "length_of_each", "contents_whole", "sender_right", "end_marker",
            "independent_decoders", "carrier_offset", "deviation", "symbol_rate",
            "modulation_error", "residual_carrier")

    def miscounted(self, decoders=None):
        """Nothing was found, as the plan says."""
        plan, report = good()
        check(report, "number_of_transmissions", False)
        for name in self.EACH:
            check(report, name, None)
        for one in report["transmissions"]:
            one.update({"pass": False, "failed": ["number_of_transmissions"], "start_s": None,
                        "end_s": None, "independent_decoders": decoders})
        plan["must_fail"] = report["must_fail"] = ["number_of_transmissions"]
        report["must_fail_met"] = True
        return plan, report

    def test_the_wrong_number_that_a_plan_expects(self):
        for decoders in [None, 0]:
            lines = self.assertVerdict(*self.miscounted(decoders), 0)
            self.assertIn("known-bad", lines[-1])
            for name in self.EACH:
                self.assertIn(f"not judged: {name}", lines)
        # Still with a reason, and never what the plan names.
        plan, report = self.miscounted()
        report["not_seen"].remove("contents_whole: a reason")
        self.assertVerdict(plan, report, 1, "report agrees with itself")
        plan, report = self.miscounted()
        plan["must_fail"] = report["must_fail"] = ["number_of_transmissions", "deviation"]
        report["must_fail_met"] = False
        self.assertVerdict(plan, report, 1, "deviation")
        # A real false that is not named.
        for name in ["contents_whole", "nothing_unplanned"]:
            plan, report = self.miscounted()
            check(report, name, False)
            report["must_fail_met"] = False
            lines = judge(plan, report)[0]
            self.assertTrue(any(line.startswith(f"FAILED  {name}:") for line in lines), name)
            report["must_fail_met"] = True
            self.assertIn("our count says otherwise", "\n".join(judge(plan, report)[0]))

    def test_decoders_that_did_not_run(self):
        """Fine with the wrong number, as expected, or with nothing sent. Else not."""
        plan, report = good()
        report["decoders"]["ran"] = True
        self.assertVerdict(plan, report, 0)
        for wrong in [None, 1, "true"]:
            report["decoders"]["ran"] = wrong
            self.assertEqual(judge(plan, report)[1], 2)
        report["decoders"] = {"ran": False, "witness 1": "a decoder", "versions": []}
        self.assertVerdict(plan, report, 1, "decoders ran")
        # Versions only if they ran, and always then.
        report["decoders"]["versions"] = ["1"]
        self.assertVerdict(plan, report, 1, "decoder named", "decoders ran")
        report["decoders"].update(ran=True, versions=[])
        self.assertVerdict(plan, report, 1, "decoder named")

        plan, report = self.miscounted()
        report["decoders"] = {"ran": False, "witness 1": "a decoder", "versions": []}
        self.assertVerdict(plan, report, 0)
        check(report, "contents_whole", True)
        report["not_seen"] = [why for why in report["not_seen"]
                              if not why.startswith("contents_whole")]
        self.assertVerdict(plan, report, 1, "decoders ran", "report agrees with itself")

        # Something was sent, and no wrong number explains it.
        plan, report = self.miscounted(0)
        report["decoders"] = {"ran": False, "witness 1": "a decoder", "versions": []}
        plan["must_fail"] = report["must_fail"] = []
        self.assertIn("FAILED  decoders ran: not, though something was sent",
                      judge(plan, report)[0])
        # Whatever needs a decoder.
        for name in ["contents_whole", "sender_right", "end_marker", "independent_decoders"]:
            plan, report = good()
            plan["transmissions"] = report["transmissions"] = []
            report["decoders"] = {"ran": False, "witness 1": "a decoder", "versions": []}
            for each in self.EACH:
                check(report, each, None)
            self.assertVerdict(plan, report, 0)
            check(report, name, True)
            self.assertVerdict(plan, report, 1, "decoders ran")

    def test_what_was_not_found_has_nothing_right(self):
        for name in self.EACH:
            plan, report = self.miscounted()
            check(report, name, True)
            self.assertVerdict(plan, report, 1, "report agrees with itself")
        for decoders in [2, -3]:
            self.assertVerdict(*self.miscounted(decoders), 1, "report agrees with itself")
        # Twice there, once found: the one that was found needs its decoder.
        for decoders, code in [(None, 2), (0, 1)]:
            plan, report = self.miscounted()
            report["transmissions"].append(
                {"id": 1, "kind": "voice", "start_s": 10.3, "end_s": 11.42, "pass": True,
                 "failed": [], "independent_decoders": decoders})
            lines, got = judge(plan, report)
            self.assertEqual(got, code, "\n".join(lines))
        for key in ["start_s", "end_s"]:
            plan, report = self.miscounted()
            report["transmissions"][0][key] = 11.42
            self.assertEqual(judge(plan, report)[1], 2)

    def test_decoders_are_null_only_for_one_not_found(self):
        for change in [{"start_s": 10.3, "end_s": 11.42}, {"start_s": 10.3},
                       {"failed": ["number_of_transmissions", "contents_whole"]},
                       {"pass": True, "failed": [], "start_s": 10.3, "end_s": 11.42}]:
            plan, report = self.miscounted()
            report["transmissions"][0].update(change)
            self.assertEqual(judge(plan, report)[1], 2, change)
        plan, report = good()
        report["transmissions"][0]["independent_decoders"] = None
        self.assertEqual(judge(plan, report)[1], 2)
        del report["transmissions"][0]["independent_decoders"]
        self.assertEqual(judge(plan, report)[1], 2)
        # One that was found needs a decoder, wrong number or not.
        plan, report = self.miscounted(0)
        report["transmissions"][0].update(start_s=10.3, end_s=11.42)
        self.assertVerdict(plan, report, 1, "each decoded")

    def test_the_wrong_number_that_no_plan_expects(self):
        plan, report = self.miscounted(0)
        del plan["must_fail"], report["must_fail"]
        report["must_fail_met"] = None
        self.assertVerdict(plan, report, 1, *self.EACH, "number_of_transmissions",
                           "each decoded", "transmission 1", "transmission 2", "transmission 3")
        plan, report = self.miscounted()
        del plan["must_fail"], report["must_fail"]
        self.assertEqual(judge(plan, report)[1], 2)
        # Named, but the check passed.
        plan, report = self.miscounted(0)
        check(report, "number_of_transmissions", True)
        report["must_fail_met"] = False
        lines = judge(plan, report)[0]
        for name in self.EACH:
            self.assertTrue(any(line.startswith(f"FAILED  {name}:") for line in lines), name)

    def test_time_on_air(self):
        # In 900 s: 640 s, then 608 s, then 600 s, then four that are spread out.
        for starts, seconds, over in [((0, 240, 480, 740), 160, True),
                                      ((0, 200, 400, 600), 152, True),
                                      ((0, 200, 400, 600), 150, False),
                                      ((0, 400, 800, 1200), 160, False)]:
            plan = good()[0]
            plan.update(transmissions=[], carriers=self.carriers(*starts, seconds=seconds))
            self.assertPlan(plan, "plan time on air", over)
        plan = good()[0]
        plan["transmissions"] = [
            {"id": n, "kind": "bert", "start_utc": f"2000-01-01T13:{4 * n:02}:00Z",
             "gain_db": -40, "frames": 4000} for n in range(4)]
        self.assertPlan(plan, "plan time on air", True)

    def test_overlaps_in_the_plan(self):
        for start, over in [("12:00:11", True), ("12:00:19", True), ("12:01:00", True),
                            ("12:01:40", False)]:
            plan = good()[0]
            plan["transmissions"][1]["start_utc"] = f"2000-01-01T{start}Z"
            if start == "12:00:19":
                # Two texts a second apart.
                plan["transmissions"][0].update(kind="text", text="x",
                                                start_utc="2000-01-01T12:00:20Z")
            self.assertPlan(plan, "plan overlap", over)
        for start, over in [("12:00:10", True), ("12:00:50", True), ("12:00:05.5", False)]:
            plan = good()[0]
            plan["carriers"] *= 2
            plan["carriers"][1] = dict(plan["carriers"][0], start_utc=f"2000-01-01T{start}Z")
            self.assertPlan(plan, "plan overlap", over)

    def test_overlaps_in_the_report(self):
        plan, report = good()
        plan["transmissions"][1]["start_utc"] = "2000-01-01T12:00:12Z"
        report["transmissions"][1].update(start_s=11.4, end_s=11.6)
        self.assertVerdict(plan, report, 1, "report overlap")
        plan, report = good()
        report["carriers"][0].update(seen=True, start_s=5.0, end_s=5.8)
        plan["carriers"][0]["seconds"] = 5.0
        report["carriers"][0]["end_s"] = 10.35
        self.assertVerdict(plan, report, 1, "report overlap")

    def test_the_times_of_a_seen_carrier(self):
        for start, end, code in [(5.0, 5.8, 0), (6.5, 7.3, 0), (3.5, 4.3, 0), (5.0, 6.3, 0),
                                 (5.0, 5.3, 0), (6.6, 7.4, 1), (3.4, 4.2, 1), (5.0, 6.4, 1),
                                 (5.0, 5.2, 1), (5.8, 5.0, 1), (5000, 5001, 1)]:
            plan, report = good()
            report["carriers"][0].update(seen=True, start_s=start, end_s=end)
            self.assertVerdict(plan, report, code, *["carrier times"] if code else [])
        # So short a carrier that only its order is wrong.
        plan, report = good()
        plan["carriers"][0]["seconds"] = 0.4
        report["carriers"][0].update(seen=True, start_s=5.0, end_s=5.0)
        self.assertVerdict(plan, report, 1, "carrier times")
        # A recording that ends within the carrier.
        plan, report = good()
        report["carriers"][0].update(seen=True, start_s=5.0, end_s=5.8)
        report["recording"]["seconds"] = 5.5
        self.assertIn(
            "FAILED  carrier times: the one of 2000-01-01T12:00:05Z is seen at 5 to 5.8 s",
            judge(plan, report)[0])
        plan, report = good()
        report["carriers"][0]["start_utc"] = "2000-01-01T12:00:06Z"
        self.assertVerdict(plan, report, 1, "carriers listed")

    def test_the_report_of_another_run(self):
        for key, value in [("run", "other"), ("program", "1111111"),
                           ("must_fail", ["deviation"])]:
            plan, report = good()
            report[key] = value
            self.assertVerdict(plan, report, 1, "same run")
        plan, report = good()
        self.assertIn("not judged: same plan", judge(plan, report)[0])
        report["program"] = plan["program"]
        del report["must_fail"]
        self.assertVerdict(plan, report, 0)
        del report["program"]
        self.assertEqual(judge(plan, report)[1], 2)

    def test_kind_decoders_and_lengths_of_each(self):
        plan, report = good()
        report["transmissions"][1]["kind"] = "voice"
        self.assertVerdict(plan, report, 1, "kinds as planned")
        plan, report = good()
        report["transmissions"][1]["independent_decoders"] = 0
        self.assertVerdict(plan, report, 1, "each decoded")
        check(report, "independent_decoders", False)
        plan["must_fail"] = report["must_fail"] = ["independent_decoders"]
        report["must_fail_met"] = True
        self.assertVerdict(plan, report, 0)
        for index, lasts, code in [(1, 0.1, 0), (1, 0.09, 1), (1, 2.0, 0), (1, 2.05, 1),
                                   (2, 60.035, 0), (2, 60.025, 1), (2, 60.125, 0),
                                   (2, 60.14, 1)]:
            plan, report = good()
            one = report["transmissions"][index]
            one["end_s"] = one["start_s"] + lasts
            self.assertVerdict(plan, report, code, *["lengths"] if code else [])

    def test_a_transmission_before_the_recording(self):
        plan, report = good()
        report["transmissions"][0].update(start_s=-0.1, end_s=1.02)
        self.assertVerdict(plan, report, 1, "recording covers the plan", "starts")

    def test_what_else_the_report_may_not_say(self):
        plan, report = good()
        report["recording"]["clipped_share"] = 1e-6
        self.assertVerdict(plan, report, 1, "recording not clipped")
        plan, report = good()
        report["checks"].append(report["checks"][0])
        self.assertVerdict(plan, report, 1, "report agrees with itself")
        plan, report = good()
        report["checks"].append({"name": "starts", "pass": True, "detail": ""})
        self.assertVerdict(plan, report, 1, "report agrees with itself")
        plan, report = good()
        report["transmissions"][0]["failed"] = ["contents_whole"]
        self.assertVerdict(plan, report, 1, "report agrees with itself")
        plan, report = good()
        report["recording"]["seconds"] = 3600
        self.assertVerdict(plan, report, 0)
        report["recording"]["seconds"] = 3601
        self.assertEqual(judge(plan, report)[1], 2)
        plan, report = good()
        plan["transmissions"][0]["payload"] = "5a" * 399
        self.assertEqual(judge(plan, report)[1], 2)

    def test_nothing_unplanned_and_between_go_together(self):
        signals = [{"start_s": 95.0, "end_s": 95.011, "hz": 441246000, "db_over_noise": 57}]
        for passed, between, listed in [(False, True, []), (False, False, []),
                                        (True, False, signals), (False, True, signals),
                                        (True, True, signals)]:
            plan, report = good()
            check(report, "nothing_unplanned", passed)
            report["between"] = {"pass": between, "signals": listed}
            report["pass"] = passed and between
            plan["must_fail"] = report["must_fail"] = [] if passed else ["nothing_unplanned"]
            report["must_fail_met"] = True if not passed else None
            lines, code = judge(plan, report)
            self.assertEqual(code, 1)
            self.assertIn("FAILED  report agrees with itself: nothing_unplanned, between and its "
                          "signals do not go together", lines)

    def test_the_limits_are_those_of_the_transmitter(self):
        def rust(path, name):
            source = (HERE.parents[1] / "crates" / path).read_text()
            return re.search(rf"const {name}: [^=]+=\s*([^;]+);", source)[1]

        def seconds(text):
            product = re.fullmatch(r"Duration::from_secs\(([\d *]+)\)", text)[1]
            return math.prod(int(n) for n in product.split("*"))

        pluto = "m17-radio/src/pluto.rs"
        channels = re.search(r"CHANNELS_HZ: \[u32; \d+\] = \[([^\]]*)\]",
                             (HERE.parents[1] / "crates" / pluto).read_text())[1]
        self.assertEqual(tuple(int(n) for n in channels.split(",") if n.strip()),
                         loop_check.CHANNELS_HZ)
        self.assertEqual(float(rust(pluto, "TX_MAX_GAIN_DB")), loop_check.TX_MAX_GAIN_DB)
        self.assertEqual(float(rust(pluto, "TX_OFF_GAIN_DB")), loop_check.TX_MIN_GAIN_DB)
        self.assertEqual(seconds(rust("hotspot/src/transmitter.rs", "LIMIT")),
                         loop_check.TX_MAX_S)
        air = "hotspot/src/air.rs"
        self.assertEqual(seconds(rust(air, "MAX_ON_AIR")), loop_check.AIR_MAX_S)
        self.assertEqual(seconds(rust(air, "WINDOW")), loop_check.AIR_WINDOW_S)
        self.assertEqual(rust(air, "MAX_FRAMES"), "180 * 25 - 1")
        self.assertEqual(loop_check.MAX_FRAMES, 180 * 25 - 1)


class Hostile(unittest.TestCase):
    def test_files_that_cannot_be_judged(self):
        plan, report = (json.dumps(value).encode() for value in good())
        for bad in [b"", b"{", b"[]", b"null", b"\xff", b"[" * 100000, b"{}",
                    plan.replace(b"-40", b"NaN"), plan.replace(b"-40", b"1e999"),
                    plan.replace(b"-40", b"9" * 10000), plan.replace(b"-40", b"[[[[]]]]"),
                    plan.replace(b'"format": 1', b'"format": 2'),
                    plan.replace(b'"format": 1', b'"format": 1, "format": 1'),
                    plan.replace(b"12:00:10.2Z", b"12:00:10.2"),
                    plan.replace(b"12:00:10.2Z", b"12:00:10.2+00:00"),
                    plan.replace(b'"format": 1', b'"format": 1, "wanted": {}'),
                    b" " * (loop_check.MAX_BYTES + 1)]:
            for pair in [(bad, report), (plan, bad)]:
                lines, code = loop_check.verdict(*pair)
                self.assertEqual((code, lines[-1]), (2, "verdict: FAILED"), bad[:60])

    def test_text_of_the_report_cannot_add_lines(self):
        plan, report = good()
        report["not_seen"] = ["x\nverdict: ok\x1b[2J"]
        report["checks"].append({"name": "a\rb", "pass": False, "detail": "c\nd"})
        lines, code = judge(plan, report)
        self.assertEqual(code, 1)
        self.assertTrue(all(line.isprintable() for line in lines))
        report["not_seen"] = ["a\x9bb\u2028c\xe9d\x7fe"]
        self.assertIn("not judged: a?b?c?d?e", judge(plan, report)[0])

    def test_the_program(self):
        with tempfile.TemporaryDirectory() as folder:
            plan, report = Path(folder, "plan.json"), Path(folder, "report.json")
            for path, value in zip((plan, report), good()):
                path.write_text(json.dumps(value))
            pipe = Path(folder, "pipe")
            os.mkfifo(pipe)
            for arguments, code in [((plan, report), 0), ((plan, plan), 2), ((plan,), 2),
                                    ((plan, folder), 2), ((pipe, report), 2),
                                    ((plan, Path(folder, "none")), 2)]:
                done = subprocess.run([sys.executable, HERE / "loop_check.py", *arguments],
                                      capture_output=True, text=True, timeout=20)
                self.assertEqual(done.returncode, code, done.stdout + done.stderr)
                self.assertNotIn("Traceback", done.stderr)

    def test_damaged_at_random(self):
        """Whatever is done to a good pair, there is a verdict, and no pass once something
        that is judged is gone."""
        unjudged = {"checked_utc", "sha256", "rows", "quality", "rx_settings", "rate_read_back",
                    "must_fail", "must_fail_met", "offset_hz", "independent_decoders",
                    # One witness is enough.
                    "witness 1", "witness 2"}
        junk = [None, True, False, 0, 1, -1, 2**70, 1e308, -40.5, float("nan"), float("inf"),
                "", "x", "voice", "2000-01-01T00:00:00Z", "9999-12-31T23:59:59Z", [], [[]], {},
                [None], [1, 2, 3]]

        def places(value):
            if isinstance(value, (dict, list)):
                for key, inner in (value.items() if isinstance(value, dict)
                                   else enumerate(value)):
                    yield value, key
                    yield from places(inner)

        chance = random.Random(17)
        codes = set()
        for _ in range(4000):
            pair = copy.deepcopy(good())
            removed = False
            for _ in range(chance.choice([1, 1, 1, 2, 5])):
                spots = [spot for side in pair for spot in places(side)]
                if not spots:
                    break
                where, key = chance.choice(spots)
                how = chance.randrange(3)
                if how == 0:
                    # An entry gone from a list may not be missed: nobody knows all the checks.
                    # The report's run and program are only for people.
                    removed |= (isinstance(where, dict) and key not in unjudged
                                and not (where is pair[1] and key in ("run", "program")))
                    del where[key]
                elif how == 1:
                    where[key] = copy.deepcopy(chance.choice(junk))
                elif isinstance(where, list):
                    where.append(copy.deepcopy(where[key]))
            data = [json.dumps(side).encode() for side in pair]
            if chance.random() < 0.1:
                side = chance.randrange(2)
                at = chance.randrange(len(data[side]))
                data[side] = (data[side][:at] + bytes([chance.randrange(256)]) * chance.choice(
                    [0, 1, 20]) + data[side][at + chance.choice([0, 1, 40]):])
            lines, code = loop_check.verdict(*data)
            codes.add(code)
            self.assertIn(code, (0, 1, 2))
            self.assertTrue(lines[-1].startswith("verdict: "))
            if removed:
                self.assertNotEqual(code, 0, data)
        self.assertEqual(codes, {0, 1, 2})


if __name__ == "__main__":
    unittest.main()
