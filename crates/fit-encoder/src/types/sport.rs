// Generated from FIT profile 21.223.0 by `python3 tools/fit-profile.py`; rerun it, don't edit.

#![allow(clippy::too_many_lines, clippy::manual_range_patterns, reason = "a generated table")]

profile_enum! {
    /// A sport, the FIT profile's `sport` type.
    Sport {
        GENERIC = 0, "generic";
        RUNNING = 1, "running";
        CYCLING = 2, "cycling";
        TRANSITION = 3, "transition";
        FITNESS_EQUIPMENT = 4, "fitness_equipment";
        SWIMMING = 5, "swimming";
        BASKETBALL = 6, "basketball";
        SOCCER = 7, "soccer";
        TENNIS = 8, "tennis";
        AMERICAN_FOOTBALL = 9, "american_football";
        TRAINING = 10, "training";
        WALKING = 11, "walking";
        CROSS_COUNTRY_SKIING = 12, "cross_country_skiing";
        ALPINE_SKIING = 13, "alpine_skiing";
        SNOWBOARDING = 14, "snowboarding";
        ROWING = 15, "rowing";
        MOUNTAINEERING = 16, "mountaineering";
        HIKING = 17, "hiking";
        MULTISPORT = 18, "multisport";
        PADDLING = 19, "paddling";
        FLYING = 20, "flying";
        E_BIKING = 21, "e_biking";
        MOTORCYCLING = 22, "motorcycling";
        BOATING = 23, "boating";
        DRIVING = 24, "driving";
        GOLF = 25, "golf";
        HANG_GLIDING = 26, "hang_gliding";
        HORSEBACK_RIDING = 27, "horseback_riding";
        HUNTING = 28, "hunting";
        FISHING = 29, "fishing";
        INLINE_SKATING = 30, "inline_skating";
        ROCK_CLIMBING = 31, "rock_climbing";
        SAILING = 32, "sailing";
        ICE_SKATING = 33, "ice_skating";
        SKY_DIVING = 34, "sky_diving";
        SNOWSHOEING = 35, "snowshoeing";
        SNOWMOBILING = 36, "snowmobiling";
        STAND_UP_PADDLEBOARDING = 37, "stand_up_paddleboarding";
        SURFING = 38, "surfing";
        WAKEBOARDING = 39, "wakeboarding";
        WATER_SKIING = 40, "water_skiing";
        KAYAKING = 41, "kayaking";
        RAFTING = 42, "rafting";
        WINDSURFING = 43, "windsurfing";
        KITESURFING = 44, "kitesurfing";
        TACTICAL = 45, "tactical";
        JUMPMASTER = 46, "jumpmaster";
        BOXING = 47, "boxing";
        FLOOR_CLIMBING = 48, "floor_climbing";
        BASEBALL = 49, "baseball";
        DIVING = 53, "diving";
        SHOOTING = 56, "shooting";
        WINTER_SPORT = 58, "winter_sport";
        GRINDING = 59, "grinding";
        HIIT = 62, "hiit";
        VIDEO_GAMING = 63, "video_gaming";
        RACKET = 64, "racket";
        WHEELCHAIR_PUSH_WALK = 65, "wheelchair_push_walk";
        WHEELCHAIR_PUSH_RUN = 66, "wheelchair_push_run";
        MEDITATION = 67, "meditation";
        PARA_SPORT = 68, "para_sport";
        DISC_GOLF = 69, "disc_golf";
        TEAM_SPORT = 70, "team_sport";
        CRICKET = 71, "cricket";
        RUGBY = 72, "rugby";
        HOCKEY = 73, "hockey";
        LACROSSE = 74, "lacrosse";
        VOLLEYBALL = 75, "volleyball";
        WATER_TUBING = 76, "water_tubing";
        WAKESURFING = 77, "wakesurfing";
        WATER_SPORT = 78, "water_sport";
        ARCHERY = 79, "archery";
        MIXED_MARTIAL_ARTS = 80, "mixed_martial_arts";
        MOTOR_SPORTS = 81, "motor_sports";
        SNORKELING = 82, "snorkeling";
        DANCE = 83, "dance";
        JUMP_ROPE = 84, "jump_rope";
        POOL_APNEA = 85, "pool_apnea";
        MOBILITY = 86, "mobility";
        GEOCACHING = 87, "geocaching";
        CANOEING = 88, "canoeing";
        ALL = 254, "all";
    }
}

profile_enum! {
    /// A sport's variant, the FIT profile's `sub_sport` type.
    SubSport {
        GENERIC = 0, "generic";
        TREADMILL = 1, "treadmill";
        STREET = 2, "street";
        TRAIL = 3, "trail";
        TRACK = 4, "track";
        SPIN = 5, "spin";
        INDOOR_CYCLING = 6, "indoor_cycling";
        ROAD = 7, "road";
        MOUNTAIN = 8, "mountain";
        DOWNHILL = 9, "downhill";
        RECUMBENT = 10, "recumbent";
        CYCLOCROSS = 11, "cyclocross";
        HAND_CYCLING = 12, "hand_cycling";
        TRACK_CYCLING = 13, "track_cycling";
        INDOOR_ROWING = 14, "indoor_rowing";
        ELLIPTICAL = 15, "elliptical";
        STAIR_CLIMBING = 16, "stair_climbing";
        LAP_SWIMMING = 17, "lap_swimming";
        OPEN_WATER = 18, "open_water";
        FLEXIBILITY_TRAINING = 19, "flexibility_training";
        STRENGTH_TRAINING = 20, "strength_training";
        WARM_UP = 21, "warm_up";
        MATCH = 22, "match";
        EXERCISE = 23, "exercise";
        CHALLENGE = 24, "challenge";
        INDOOR_SKIING = 25, "indoor_skiing";
        CARDIO_TRAINING = 26, "cardio_training";
        INDOOR_WALKING = 27, "indoor_walking";
        E_BIKE_FITNESS = 28, "e_bike_fitness";
        BMX = 29, "bmx";
        CASUAL_WALKING = 30, "casual_walking";
        SPEED_WALKING = 31, "speed_walking";
        BIKE_TO_RUN_TRANSITION = 32, "bike_to_run_transition";
        RUN_TO_BIKE_TRANSITION = 33, "run_to_bike_transition";
        SWIM_TO_BIKE_TRANSITION = 34, "swim_to_bike_transition";
        ATV = 35, "atv";
        MOTOCROSS = 36, "motocross";
        BACKCOUNTRY = 37, "backcountry";
        RESORT = 38, "resort";
        RC_DRONE = 39, "rc_drone";
        WINGSUIT = 40, "wingsuit";
        WHITEWATER = 41, "whitewater";
        SKATE_SKIING = 42, "skate_skiing";
        YOGA = 43, "yoga";
        PILATES = 44, "pilates";
        INDOOR_RUNNING = 45, "indoor_running";
        GRAVEL_CYCLING = 46, "gravel_cycling";
        E_BIKE_MOUNTAIN = 47, "e_bike_mountain";
        COMMUTING = 48, "commuting";
        MIXED_SURFACE = 49, "mixed_surface";
        NAVIGATE = 50, "navigate";
        TRACK_ME = 51, "track_me";
        MAP = 52, "map";
        SINGLE_GAS_DIVING = 53, "single_gas_diving";
        MULTI_GAS_DIVING = 54, "multi_gas_diving";
        GAUGE_DIVING = 55, "gauge_diving";
        APNEA_DIVING = 56, "apnea_diving";
        APNEA_HUNTING = 57, "apnea_hunting";
        VIRTUAL_ACTIVITY = 58, "virtual_activity";
        OBSTACLE = 59, "obstacle";
        BREATHING = 62, "breathing";
        CCR_DIVING = 63, "ccr_diving";
        SAIL_RACE = 65, "sail_race";
        EXPEDITION = 66, "expedition";
        ULTRA = 67, "ultra";
        INDOOR_CLIMBING = 68, "indoor_climbing";
        BOULDERING = 69, "bouldering";
        HIIT = 70, "hiit";
        INDOOR_GRINDING = 71, "indoor_grinding";
        HUNTING_WITH_DOGS = 72, "hunting_with_dogs";
        AMRAP = 73, "amrap";
        EMOM = 74, "emom";
        TABATA = 75, "tabata";
        ESPORT = 77, "esport";
        TRIATHLON = 78, "triathlon";
        DUATHLON = 79, "duathlon";
        BRICK = 80, "brick";
        SWIM_RUN = 81, "swim_run";
        ADVENTURE_RACE = 82, "adventure_race";
        TRUCKER_WORKOUT = 83, "trucker_workout";
        PICKLEBALL = 84, "pickleball";
        PADEL = 85, "padel";
        INDOOR_WHEELCHAIR_WALK = 86, "indoor_wheelchair_walk";
        INDOOR_WHEELCHAIR_RUN = 87, "indoor_wheelchair_run";
        INDOOR_HAND_CYCLING = 88, "indoor_hand_cycling";
        FIELD = 90, "field";
        ICE = 91, "ice";
        ULTIMATE = 92, "ultimate";
        PLATFORM = 93, "platform";
        SQUASH = 94, "squash";
        BADMINTON = 95, "badminton";
        RACQUETBALL = 96, "racquetball";
        TABLE_TENNIS = 97, "table_tennis";
        OVERLAND = 98, "overland";
        TROLLING_MOTOR = 99, "trolling_motor";
        FLY_CANOPY = 110, "fly_canopy";
        FLY_PARAGLIDE = 111, "fly_paraglide";
        FLY_PARAMOTOR = 112, "fly_paramotor";
        FLY_PRESSURIZED = 113, "fly_pressurized";
        FLY_NAVIGATE = 114, "fly_navigate";
        FLY_TIMER = 115, "fly_timer";
        FLY_ALTIMETER = 116, "fly_altimeter";
        FLY_WX = 117, "fly_wx";
        FLY_VFR = 118, "fly_vfr";
        FLY_IFR = 119, "fly_ifr";
        DYNAMIC_APNEA = 121, "dynamic_apnea";
        ENDURO = 123, "enduro";
        RUCKING = 124, "rucking";
        RALLY = 125, "rally";
        POOL_TRIATHLON = 126, "pool_triathlon";
        E_BIKE_ENDURO = 127, "e_bike_enduro";
        STATION = 147, "station";
        ALL = 254, "all";
    }
}

impl Sport {
    /// The sub-sports the profile lists under this sport, such as `squash` under `racket`.
    #[must_use]
    pub const fn sub_sports(self) -> &'static [SubSport] {
        match self.0 {
            0 => &[SubSport::EXPEDITION, SubSport::TROLLING_MOTOR],
            1 => &[
                SubSport::TREADMILL,
                SubSport::STREET,
                SubSport::TRAIL,
                SubSport::TRACK,
                SubSport::INDOOR_RUNNING,
                SubSport::ULTRA,
                SubSport::ADVENTURE_RACE,
            ],
            2 => &[
                SubSport::SPIN,
                SubSport::INDOOR_CYCLING,
                SubSport::ROAD,
                SubSport::MOUNTAIN,
                SubSport::DOWNHILL,
                SubSport::RECUMBENT,
                SubSport::CYCLOCROSS,
                SubSport::HAND_CYCLING,
                SubSport::TRACK_CYCLING,
                SubSport::BMX,
                SubSport::GRAVEL_CYCLING,
                SubSport::E_BIKE_MOUNTAIN,
                SubSport::COMMUTING,
                SubSport::MIXED_SURFACE,
                SubSport::ENDURO,
                SubSport::E_BIKE_ENDURO,
            ],
            3 => &[
                SubSport::BIKE_TO_RUN_TRANSITION,
                SubSport::RUN_TO_BIKE_TRANSITION,
                SubSport::SWIM_TO_BIKE_TRANSITION,
            ],
            4 => &[
                SubSport::TREADMILL,
                SubSport::INDOOR_CYCLING,
                SubSport::INDOOR_ROWING,
                SubSport::ELLIPTICAL,
                SubSport::STAIR_CLIMBING,
                SubSport::INDOOR_SKIING,
                SubSport::INDOOR_WALKING,
                SubSport::PILATES,
            ],
            5 => &[SubSport::LAP_SWIMMING, SubSport::OPEN_WATER],
            8 => &[SubSport::WARM_UP, SubSport::MATCH, SubSport::EXERCISE],
            10 => &[
                SubSport::FLEXIBILITY_TRAINING,
                SubSport::STRENGTH_TRAINING,
                SubSport::CARDIO_TRAINING,
                SubSport::YOGA,
            ],
            11 => &[SubSport::INDOOR_WALKING, SubSport::CASUAL_WALKING, SubSport::SPEED_WALKING],
            12 => &[SubSport::SKATE_SKIING],
            13 | 14 => &[SubSport::BACKCOUNTRY, SubSport::RESORT],
            17 => &[SubSport::RUCKING],
            18 => &[
                SubSport::TRIATHLON,
                SubSport::DUATHLON,
                SubSport::BRICK,
                SubSport::SWIM_RUN,
                SubSport::ADVENTURE_RACE,
                SubSport::POOL_TRIATHLON,
                SubSport::STATION,
            ],
            20 => &[
                SubSport::RC_DRONE,
                SubSport::WINGSUIT,
                SubSport::FLY_CANOPY,
                SubSport::FLY_PARAGLIDE,
                SubSport::FLY_PARAMOTOR,
                SubSport::FLY_PRESSURIZED,
                SubSport::FLY_NAVIGATE,
                SubSport::FLY_TIMER,
                SubSport::FLY_ALTIMETER,
                SubSport::FLY_WX,
                SubSport::FLY_VFR,
                SubSport::FLY_IFR,
            ],
            21 => &[SubSport::E_BIKE_FITNESS],
            22 => &[SubSport::ATV, SubSport::MOTOCROSS],
            28 => &[SubSport::HUNTING_WITH_DOGS],
            31 => &[SubSport::INDOOR_CLIMBING, SubSport::BOULDERING],
            32 => &[SubSport::SAIL_RACE],
            41 | 42 => &[SubSport::WHITEWATER],
            53 => &[
                SubSport::SINGLE_GAS_DIVING,
                SubSport::MULTI_GAS_DIVING,
                SubSport::GAUGE_DIVING,
                SubSport::APNEA_DIVING,
                SubSport::APNEA_HUNTING,
                SubSport::CCR_DIVING,
            ],
            62 => &[SubSport::HIIT, SubSport::AMRAP, SubSport::EMOM, SubSport::TABATA],
            64 => &[
                SubSport::PICKLEBALL,
                SubSport::PADEL,
                SubSport::PLATFORM,
                SubSport::SQUASH,
                SubSport::BADMINTON,
                SubSport::RACQUETBALL,
                SubSport::TABLE_TENNIS,
            ],
            73 => &[SubSport::FIELD, SubSport::ICE],
            81 => &[SubSport::RALLY],
            _ => &[],
        }
    }
}

impl SubSport {
    /// The sports the profile lists this sub-sport under, such as `racket` for `squash`. Empty
    /// for one it lists under none, such as `generic`, which goes with any sport.
    #[must_use]
    pub const fn sports(self) -> &'static [Sport] {
        match self.0 {
            1 => &[Sport::RUNNING, Sport::FITNESS_EQUIPMENT],
            2 | 3 | 4 | 45 | 67 => &[Sport::RUNNING],
            5 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 29 | 46 | 47 | 48 | 49 | 123 | 127 => {
                &[Sport::CYCLING]
            }
            6 => &[Sport::CYCLING, Sport::FITNESS_EQUIPMENT],
            14 | 15 | 16 | 25 | 44 => &[Sport::FITNESS_EQUIPMENT],
            17 | 18 => &[Sport::SWIMMING],
            19 | 20 | 26 | 43 => &[Sport::TRAINING],
            21 | 22 | 23 => &[Sport::TENNIS],
            27 => &[Sport::WALKING, Sport::FITNESS_EQUIPMENT],
            28 => &[Sport::E_BIKING],
            30 | 31 => &[Sport::WALKING],
            32 | 33 | 34 => &[Sport::TRANSITION],
            35 | 36 => &[Sport::MOTORCYCLING],
            37 | 38 => &[Sport::ALPINE_SKIING, Sport::SNOWBOARDING],
            39 | 40 | 110 | 111 | 112 | 113 | 114 | 115 | 116 | 117 | 118 | 119 => &[Sport::FLYING],
            41 => &[Sport::KAYAKING, Sport::RAFTING],
            42 => &[Sport::CROSS_COUNTRY_SKIING],
            53 | 54 | 55 | 56 | 57 | 63 => &[Sport::DIVING],
            65 => &[Sport::SAILING],
            66 | 99 => &[Sport::GENERIC],
            68 | 69 => &[Sport::ROCK_CLIMBING],
            70 | 73 | 74 | 75 => &[Sport::HIIT],
            72 => &[Sport::HUNTING],
            78 | 79 | 80 | 81 | 126 | 147 => &[Sport::MULTISPORT],
            82 => &[Sport::MULTISPORT, Sport::RUNNING],
            84 | 85 | 93 | 94 | 95 | 96 | 97 => &[Sport::RACKET],
            90 | 91 => &[Sport::HOCKEY],
            124 => &[Sport::HIKING],
            125 => &[Sport::MOTOR_SPORTS],
            _ => &[],
        }
    }
}
