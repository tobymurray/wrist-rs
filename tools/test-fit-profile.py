#!/usr/bin/env python3
"""Tests for fit-profile.py: python3 tools/test-fit-profile.py"""
import importlib.util
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location('fit_profile', Path(__file__).parent / 'fit-profile.py')
fit_profile = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fit_profile)

PROFILE = '''\
const Profile = {
    version: {
        major: 21,
        minor: 223,
        patch: 0,
        type: "Release"
    },
    messages: {
        12: {
            name: "sport",
        },
    },
types: {
   sport: {
       0: "generic",
       1: "running", // A note on a sport
       2: "eBiking",
       53: "diving",
       64: "racket",
       254: "all", // All
       },
   sportBits0: {
       0x01: "generic",
       },
   subSport: {
       0: "generic",
       1: "treadmill", // Run/Generic
       28: "eBikeFitness", // E-Biking
       59: "obstacle", // Mud
       63: "ccrDiving", // Rebreather
       83: "truckerWorkout", // Trucker
       94: "squash", // Racket
       95: "badminton", // Racket
       147: "station",
       254: "all",
       },
   swimStroke: {
       0: "freestyle",
       7: "imByRound", // A note
       },
   exerciseCategory: {
       0: "benchPress",
       65534: "unknown",
       },
}
'''


def with_sub_sports(lines):
    return PROFILE.replace('       94: "squash", // Racket\n', lines)


class Names(unittest.TestCase):
    def test_camel_case_becomes_snake_case(self):
        cases = {'eBikeFitness': 'e_bike_fitness', 'flyIfr': 'fly_ifr', 'hiit': 'hiit', 'trackMe': 'track_me'}
        for camel, snake in cases.items():
            self.assertEqual(fit_profile.snake(camel), snake)


class Generate(unittest.TestCase):
    def setUp(self):
        self.code = fit_profile.generate(PROFILE)

    def test_the_header_names_the_version_and_the_command(self):
        first = self.code.splitlines()[0]
        self.assertIn('FIT profile 21.223.0', first)
        self.assertIn('`python3 tools/fit-profile.py`', first)

    def test_every_value_is_a_named_constant(self):
        for line in ['GENERIC = 0, "generic";', 'E_BIKING = 2, "e_biking";',
                     'E_BIKE_FITNESS = 28, "e_bike_fitness";', 'STATION = 147, "station";',
                     'IM_BY_ROUND = 7, "im_by_round";', 'UNKNOWN = 65534, "unknown";',
                     'ExerciseCategory(u16) {', 'SwimStroke {']:
            self.assertIn(line, self.code)
        self.assertNotIn('0x01', self.code)

    def test_only_goals_carry_all(self):
        self.assertNotIn('"all"', self.code)
        self.assertNotIn('254', self.code)

    def test_notes_name_a_sub_sports_sports(self):
        self.assertIn('0 => Sports::Any,', self.code)
        self.assertIn('1 => Sports::Listed(&[Sport::RUNNING, Sport::GENERIC]),', self.code)
        self.assertIn('28 => Sports::Listed(&[Sport::E_BIKING]),', self.code)
        self.assertIn('63 => Sports::Listed(&[Sport::DIVING]),', self.code)
        self.assertIn('94 | 95 => Sports::Listed(&[Sport::RACKET]),', self.code)
        self.assertIn('_ => Sports::Unstated,', self.code)

    def test_sub_sports_under_no_stated_sport_have_no_arm(self):
        sports = self.code[self.code.index('pub const fn sports'):]
        for v in ['59', '83', '147']:
            self.assertNotIn(f'\n            {v} =>', sports)
            self.assertNotIn(f' | {v} ', sports)


class Refuse(unittest.TestCase):
    def refused(self, text, message):
        with self.assertRaises(fit_profile.ProfileError) as e:
            fit_profile.generate(text)
        self.assertIn(message, str(e.exception))

    def test_a_note_naming_an_unknown_sport(self):
        self.refused(with_sub_sports('       94: "squash", // Racquet\n'), "'Racquet'")
        self.refused(with_sub_sports('       94: "squash", // Racket/Wall\n'), "'Racket/Wall'")

    def test_an_entry_it_cannot_read(self):
        self.refused(with_sub_sports('       94: squash,\n'), 'unreadable entry')

    def test_values_out_of_order_or_repeated(self):
        self.refused(with_sub_sports('       60: "squash", // Racket\n'), 'out of order')
        self.refused(with_sub_sports('       94: "generic", // Racket\n'), 'repeated')
        self.refused(PROFILE.replace('147: "station"', '255: "station"'), 'out of order')
        self.refused(PROFILE.replace('65534: "unknown"', '65535: "unknown"'), 'past 65534')

    def test_a_missing_table_or_version(self):
        self.refused(PROFILE.replace('subSport:', 'subSports:'), 'no type subSport')
        self.refused(PROFILE.replace('types:', 'kinds:'), 'no types')
        self.refused(PROFILE.replace('major', 'majr'), 'no profile version')


class Read(unittest.TestCase):
    def test_a_path(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / 'profile.js'
            path.write_text(PROFILE)
            self.assertEqual(fit_profile.read(str(path)), PROFILE)


if __name__ == '__main__':
    unittest.main()
