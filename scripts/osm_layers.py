"""Curated OSM tag-to-raster layer catalog for the GeoTIFF web map."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Self


class Expr(str):
    """SQL expression that also carries its structured predicate tree."""

    node: dict[str, object]

    def __new__(cls, sql: str, node: dict[str, object]) -> Self:
        instance = super().__new__(cls, sql)
        instance.node = node
        return instance


def _node(expression: str) -> dict[str, object]:
    node = getattr(expression, "node", None)
    if not isinstance(node, dict):
        raise TypeError(f"expression is not a predicate Expr: {expression!r}")
    return node


def _lit(value: str) -> str:
    return "'" + value.replace("'", "''") + "'"


def _eq(column: str, value: str) -> Expr:
    return Expr(
        f"COALESCE({column} = {_lit(value)}, 0)",
        {"op": "eq", "column": column, "value": value},
    )


def _in(column: str, values: tuple[str, ...]) -> Expr:
    quoted = ", ".join(_lit(value) for value in values)
    return Expr(
        f"COALESCE({column} IN ({quoted}), 0)",
        {"op": "in", "column": column, "values": list(values)},
    )


def _not_in(column: str, values: tuple[str, ...]) -> Expr:
    quoted = ", ".join(_lit(value) for value in values)
    return Expr(
        f"COALESCE({column} NOT IN ({quoted}), 0)",
        {"op": "not_in", "column": column, "values": list(values)},
    )


def _present(column: str) -> Expr:
    return Expr(
        f"COALESCE(({column} IS NOT NULL AND {column} <> ''), 0)",
        {"op": "present", "column": column},
    )


def _ge_real(column: str, value: int) -> Expr:
    return Expr(
        f"COALESCE(CAST({column} AS REAL) >= {value}, 0)",
        {"op": "ge_real", "column": column, "value": value},
    )


def _token(column: str, values: tuple[str, ...]) -> Expr:
    """Match a semicolon-separated OSM tag value against any token."""
    pieces = []
    normalized = f"replace(replace(COALESCE({column}, ''), ';', ','), ' ', '')"
    for value in values:
        token = _lit(f",{value},")
        pieces.append(f"instr(',' || {normalized} || ',', {token}) > 0")
    return Expr(
        "COALESCE((" + " OR ".join(pieces) + "), 0)",
        {"op": "token", "column": column, "values": list(values)},
    )


def _any(*expressions: str) -> Expr:
    joined = " OR ".join(f"COALESCE(({expression}), 0)" for expression in expressions)
    return Expr(f"({joined})", {"op": "any", "args": [_node(e) for e in expressions]})


def _all(*expressions: str) -> Expr:
    joined = " AND ".join(f"COALESCE(({expression}), 0)" for expression in expressions)
    return Expr(f"({joined})", {"op": "all", "args": [_node(e) for e in expressions]})


def _not(expression: str) -> Expr:
    return Expr(f"(NOT COALESCE(({expression}), 0))", {"op": "not", "arg": _node(expression)})


@dataclass(frozen=True)
class LayerSpec:
    name: str
    label: str
    category: str
    where: Expr


OSM_TAG_FIELDS = (
    "amenity",
    "abandoned",
    "access",
    "advertising",
    "aerodrome:type",
    "atm",
    "artwork_type",
    "attraction",
    "bar",
    "barrier",
    "bath:type",
    "bench",
    "brewery",
    "bicycle",
    "bicycle_parking",
    "building",
    "building:levels",
    "bus",
    "caravans",
    "castle_type",
    "club",
    "construction",
    "covered",
    "craft",
    "cuisine",
    "delivery",
    "denomination",
    "diet:vegetarian",
    "diet:vegan",
    "denotation",
    "diplomatic",
    "disused",
    "dog",
    "drinking_water",
    "drive_in",
    "drive_through",
    "emergency",
    "fee",
    "female",
    "ferry",
    "fireplace",
    "foot",
    "free_wifi",
    "government",
    "harbour:category",
    "healthcare",
    "healthcare:speciality",
    "highway",
    "historic",
    "horse",
    "industrial",
    "information",
    "intermittent",
    "internet_access",
    "internet_access:fee",
    "landuse",
    "leisure",
    "male",
    "man_made",
    "microbrewery",
    "military",
    "motor_vehicle",
    "motorcar",
    "motorcycle",
    "hgv",
    "museum",
    "natural",
    "office",
    "opening_hours",
    "operator",
    "operator:type",
    "outdoor_seating",
    "parking",
    "place",
    "power",
    "power_supply",
    "public",
    "public_transport",
    "railway",
    "religion",
    "restaurant",
    "reservation",
    "residential",
    "ruins",
    "sanitary_dump_station",
    "seasonal",
    "second_hand",
    "service",
    "shelter",
    "shelter_type",
    "shop",
    "smoking",
    "sport",
    "takeaway",
    "tents",
    "toilets",
    "tourism",
    "tower:type",
    "vegetarian",
    "vegan",
    "vehicle",
    "water",
    "wheelchair",
    "wifi",
)


# --- Building and place predicates ---------------------------------------

RESIDENTIAL_BUILDINGS = (
    "residential",
    "house",
    "apartments",
    "detached",
    "semidetached_house",
    "terrace",
    "dormitory",
    "bungalow",
    "villa",
    "cabin",
    "static_caravan",
    "barracks",
    "houseboat",
    "stilt_house",
    "farmhouse",
    "ger",
    "trullo",
    "duplex",
    "townhouse",
)

RESIDENTIAL = _any(
    _token("building", RESIDENTIAL_BUILDINGS),
    _present("residential"),
    _eq("landuse", "residential"),
    _eq("tourism", "apartment"),
)

OFFICES = _any(
    _eq("building", "office"),
    _present("office"),
)

SCHOOLS = _any(
    _in(
        "amenity",
        (
            "school",
            "kindergarten",
            "music_school",
            "language_school",
            "driving_school",
        ),
    ),
    _in("building", ("school", "kindergarten")),
)

HIGHER_EDUCATION = _any(
    _in("amenity", ("college", "university")),
    _in("building", ("college", "university")),
)

HOSPITALS = _any(
    _in("amenity", ("hospital", "clinic", "doctors")),
    _eq("building", "hospital"),
    _present("healthcare"),
    _present("healthcare_speciality"),
    _eq("government", "healthcare"),
)

DENTISTS = _any(_eq("amenity", "dentist"), _eq("healthcare", "dentist"))

PHARMACIES = _any(
    _eq("amenity", "pharmacy"),
    _eq("healthcare", "pharmacy"),
    _eq("shop", "chemist"),
)

WORSHIP = _any(
    _eq("amenity", "place_of_worship"),
    _token(
        "building",
        ("church", "chapel", "mosque", "synagogue", "temple", "cathedral"),
    ),
    _present("religion"),
    _present("denomination"),
)

RELIGION_LAYERS = (
    ("osm_christian", "Christian", ("christian",)),
    ("osm_muslim", "Muslim", ("muslim", "islam", "islamic")),
    ("osm_buddhist", "Buddhist", ("buddhist",)),
    ("osm_hindu", "Hindu", ("hindu",)),
    ("osm_jewish", "Jewish", ("jewish",)),
)

HOTELS = _any(
    _eq("building", "hotel"),
    _in("tourism", ("hotel", "motel", "hostel", "guest_house", "chalet")),
)

INDUSTRIAL = _any(
    _in("landuse", ("industrial", "landfill", "quarry")),
    _token("building", ("industrial", "manufacture", "factory")),
    _present("industrial"),
    _in(
        "man_made",
        ("works", "water_works", "wastewater_plant", "crane", "mineshaft"),
    ),
    _in("amenity", ("waste_disposal", "waste_transfer_station")),
    _eq("sanitary_dump_station", "yes"),
    _eq("harbour_category", "industrial"),
)

COMMERCIAL_AREAS = _any(
    _eq("landuse", "commercial"),
    _token("building", ("commercial",)),
)

RETAIL_AREAS = _any(
    _eq("landuse", "retail"),
    _token("building", ("retail",)),
)

CONSTRUCTION = _any(
    _eq("building", "construction"),
    _eq("landuse", "construction"),
    _present("construction"),
)

GARAGES_SHEDS = _token(
    "building",
    (
        "garage",
        "garages",
        "shed",
        "carport",
        "outbuilding",
        "barn",
        "cowshed",
        "stable",
        "farm_auxiliary",
        "greenhouse",
        "allotment_house",
        "boathouse",
    ),
)

ROOFS = _eq("building", "roof")

BUNKERS = _any(
    _token("building", ("bunker",)),
    _eq("military", "bunker"),
    _eq("historic", "bunker"),
    _eq("ruins", "bunker"),
)

CASTLES = _any(
    _in("historic", ("castle", "manor", "palace")),
    _token("building", ("castle", "palace")),
    _present("castle_type"),
)

FORTS_GATES = _any(
    _in("historic", ("fort", "fortress", "city_gate", "citywalls")),
    _token("building", ("fort", "city_gate")),
)

RUINS = _any(
    _in("historic", ("ruins", "yes", "building")),
    _eq("ruins", "yes"),
    _eq("ruins", "building"),
    _token("building", ("ruins",)),
)

MONUMENTS = _in(
    "historic",
    (
        "monument",
        "memorial",
        "archaeological_site",
        "wayside_cross",
        "wayside_shrine",
        "tomb",
        "boundary_stone",
    ),
)

HISTORIC_SITES = _present("historic")

ABANDONED = _any(
    _eq("abandoned", "yes"),
    _eq("building", "abandoned"),
    _eq("disused", "yes"),
)

HEIGHT_30M = _all(
    _present("building_levels"),
    _ge_real("building_levels", 10),
)
HEIGHT_60M = _all(
    _present("building_levels"),
    _ge_real("building_levels", 20),
)
HEIGHT_90M = _all(
    _present("building_levels"),
    _ge_real("building_levels", 30),
)


# --- Food & drink predicates ---------------------------------------------

RESTAURANTS = _any(
    _eq("amenity", "restaurant"),
    _eq("restaurant", "yes"),
)

FAST_FOOD = _eq("amenity", "fast_food")
CAFES = _eq("amenity", "cafe")
COFFEE_SHOPS = _any(
    _eq("shop", "coffee"),
    _token("cuisine", ("coffee_shop",)),
)
BARS = _any(
    _eq("amenity", "bar"),
    _eq("craft", "brewery"),
    _eq("brewery", "yes"),
    _eq("microbrewery", "yes"),
    _eq("bar", "yes"),
    _eq("club", "yes"),
)
NIGHTCLUBS = _in("amenity", ("nightclub", "stripclub"))
PUBS = _in("amenity", ("pub", "biergarten"))
FOOD_COURTS = _eq("amenity", "food_court")
ICE_CREAM = _any(
    _eq("amenity", "ice_cream"),
    _eq("shop", "ice_cream"),
    _token("cuisine", ("ice_cream",)),
)

CUISINE_SPECS = (
    ("osm_cuisine_american", "American Food", ("american",)),
    ("osm_cuisine_arab", "Middle Eastern Food", ("arab",)),
    ("osm_cuisine_asian", "Asian Food", ("asian",)),
    ("osm_cuisine_barbecue", "Barbecue", ("barbecue",)),
    ("osm_cuisine_brazilian", "Brazilian Food", ("brazilian",)),
    ("osm_cuisine_breakfast", "Breakfast", ("breakfast",)),
    ("osm_cuisine_burger", "Burgers", ("burger",)),
    ("osm_cuisine_cake", "Cakes & Pastry", ("cake", "pastry")),
    ("osm_cuisine_chicken", "Chicken Restaurants", ("chicken",)),
    ("osm_cuisine_chinese", "Chinese Food", ("chinese",)),
    ("osm_cuisine_fine_dining", "Fine Dining", ("fine_dining",)),
    ("osm_cuisine_indian", "Indian Food", ("indian",)),
    (
        "osm_cuisine_international_local",
        "International & Local Food",
        ("international", "regional", "local"),
    ),
    ("osm_cuisine_italian", "Italian Food", ("italian", "pasta")),
    ("osm_cuisine_japanese", "Japanese Food", ("japanese",)),
    ("osm_cuisine_kebab", "Kebabs", ("kebab",)),
    ("osm_cuisine_korean", "Korean Food", ("korean",)),
    ("osm_cuisine_mediterranean", "Mediterranean Food", ("mediterranean",)),
    ("osm_cuisine_mexican", "Mexican Food", ("mexican",)),
    ("osm_cuisine_noodle", "Noodles", ("noodle",)),
    ("osm_cuisine_pizza", "Pizza", ("pizza",)),
    ("osm_cuisine_seafood", "Seafood", ("seafood",)),
    ("osm_cuisine_spanish", "Spanish Food", ("spanish",)),
    ("osm_cuisine_sushi", "Sushi", ("sushi",)),
    ("osm_cuisine_texmex", "Tex-Mex", ("tex-mex", "tex_mex")),
    ("osm_cuisine_thai", "Thai Food", ("thai",)),
    ("osm_cuisine_turkish", "Turkish Food", ("turkish",)),
    ("osm_cuisine_vietnamese", "Vietnamese Food", ("vietnamese",)),
)

ALL_CUISINE_TOKENS = tuple(
    token for _name, _label, tokens in CUISINE_SPECS for token in tokens
)
KNOWN_CUISINE = _token("cuisine", ALL_CUISINE_TOKENS)

AMBIGUOUS_RESTAURANTS = _all(
    RESTAURANTS,
    _not(_present("cuisine")),
)

VEGETARIAN = _any(
    _in("diet_vegetarian", ("yes", "only", "ONLY")),
    _in("diet_vegan", ("yes", "only", "ONLY")),
    _in("vegetarian", ("yes", "only")),
    _in("vegan", ("yes", "only")),
)

# --- Shop predicates ------------------------------------------------------

BAKERIES = _any(
    _in("shop", ("bakery", "pastry", "confectionery")),
    _in("craft", ("bakery", "confectionery")),
)
BEVERAGES = _any(
    _eq("shop", "beverages"),
    _token("cuisine", ("juice",)),
)
BUTCHERS_DAIRY = _in("shop", ("butcher", "dairy"))
CONVENIENCE = _in(
    "shop",
    (
        "convenience",
        "general",
        "kiosk",
        "supermarket",
        "greengrocer",
        "copyshop",
    ),
)
DELI_SANDWICH = _any(
    _eq("shop", "deli"),
    _token("cuisine", ("sandwich",)),
)
DRY_CLEANING = _eq("shop", "dry_cleaning")
FABRIC_CRAFT = _any(
    _in("shop", ("fabric", "craft")),
    _eq("craft", "handicraft"),
)
FLORISTS = _eq("shop", "florist")
GAS_STATIONS = _any(
    _eq("shop", "gas"),
    _eq("amenity", "fuel"),
)
LAUNDRY = _eq("shop", "laundry")
MALLS = _in("shop", ("mall", "department_store"))
FASHION_BEAUTY = _in(
    "shop",
    (
        "clothes",
        "fashion",
        "fashion_accessories",
        "boutique",
        "shoes",
        "tailor",
        "leather",
        "bag",
        "jewelry",
        "jewellery",
        "watches",
        "beauty",
        "cosmetics",
        "perfumery",
        "hairdresser",
    ),
)
MASSAGE = _eq("shop", "massage")
OUTDOOR_SHOPS = _eq("shop", "outdoor")
PAINT_SHOPS = _eq("shop", "paint")
SECONDHAND = _any(
    _in("shop", ("second_hand", "antiques", "charity")),
    _not_in("second_hand", ("no",)),
)
PAWNBROKERS = _in(
    "shop",
    ("pawnbroker", "money_lender", "storage_rental", "lottery"),
)
TATTOO = _eq("shop", "tattoo")
TRAVEL_AGENCIES = _any(
    _eq("shop", "travel_agency"),
    _eq("office", "travel_agent"),
)
WINE_WINERIES = _any(
    _in("shop", ("wine", "alcohol")),
    _eq("craft", "winery"),
    _eq("tourism", "winery"),
)
PET_STUFF = _any(
    _in("shop", ("pet", "pet_grooming")),
    _eq("leisure", "dog_park"),
    _eq("dog", "yes"),
    _eq("amenity", "veterinary"),
)
FARMS = _any(
    _eq("shop", "farm"),
    _eq("place", "farm"),
    _in("landuse", ("farmland", "farmyard", "orchard", "vineyard")),
)
LIBRARIES = _any(
    _eq("amenity", "library"),
    _in("shop", ("books", "bookshop", "stationery")),
)
ART_GALLERIES = _any(
    _eq("amenity", "arts_centre"),
    _in("tourism", ("gallery", "artwork")),
    _eq("shop", "art"),
    _present("artwork_type"),
)

SPECIFIC_SHOP_PREDICATES = _any(
    BAKERIES,
    BEVERAGES,
    BUTCHERS_DAIRY,
    COFFEE_SHOPS,
    CONVENIENCE,
    DELI_SANDWICH,
    DRY_CLEANING,
    FABRIC_CRAFT,
    FLORISTS,
    GAS_STATIONS,
    LAUNDRY,
    MALLS,
    FASHION_BEAUTY,
    MASSAGE,
    OUTDOOR_SHOPS,
    PAINT_SHOPS,
    SECONDHAND,
    PAWNBROKERS,
    TATTOO,
    TRAVEL_AGENCIES,
    WINE_WINERIES,
    PET_STUFF,
    FARMS,
    LIBRARIES,
    ART_GALLERIES,
    ICE_CREAM,
)

AMBIGUOUS_SHOPS = _all(
    _present("shop"),
    _not(SPECIFIC_SHOP_PREDICATES),
)


# --- Services, culture, nature, transport --------------------------------

ATMS = _any(_eq("amenity", "atm"), _eq("atm", "yes"))
BANKS = _eq("amenity", "bank")
BENCHES = _any(_eq("amenity", "bench"), _eq("bench", "yes"))
TOILETS = _any(
    _eq("amenity", "toilets"),
    _eq("building", "toilets"),
    _eq("toilets", "yes"),
)
CUSTOMER_TOILETS = _all(TOILETS, _eq("access", "customers"))
NO_TOILETS = _eq("toilets", "no")
DRINKING_WATER = _any(
    _eq("amenity", "drinking_water"),
    _eq("drinking_water", "yes"),
)
NO_DRINKING_WATER = _eq("drinking_water", "no")
SHOWERS = _eq("amenity", "shower")
PUBLIC_BATHS = _any(
    _eq("amenity", "public_bath"),
    _present("bath_type"),
)
SAUNA_SPRINGS = _any(
    _eq("leisure", "sauna"),
    _in("natural", ("hot_spring", "spring")),
)
INTERNET_CAFES = _eq("amenity", "internet_cafe")
CINEMAS = _eq("amenity", "cinema")
CASINOS = _eq("amenity", "casino")
EVENTS_VENUES = _in(
    "amenity",
    (
        "events_venue",
        "community_centre",
        "conference_centre",
        "exhibition_centre",
    ),
)
MUSEUMS = _any(_eq("tourism", "museum"), _present("museum"))
AQUARIUMS = _eq("tourism", "aquarium")
THEME_PARKS = _any(
    _in("tourism", ("theme_park", "zoo", "attraction")),
    _present("attraction"),
    _eq("leisure", "amusement_arcade"),
)
VIEWPOINTS = _eq("tourism", "viewpoint")
TOURIST_INFO = _any(
    _eq("tourism", "information"),
    _present("information"),
)
AMBIGUOUS_TOURISM = _eq("tourism", "yes")
FREE_WIFI = _any(
    _in("internet_access", ("wlan", "yes")),
    _in("wifi", ("free", "yes")),
    _eq("free_wifi", "yes"),
    _eq("internet_access_fee", "no"),
)
FIREPITS_BBQ = _any(
    _eq("fireplace", "yes"),
    _in("leisure", ("firepit", "bbq")),
    _in("amenity", ("bbq", "firepit")),
)
OUTDOOR_SEATING = _any(
    _in("leisure", ("outdoor_seating", "bandstand")),
    _eq("outdoor_seating", "yes"),
)
PETS = PET_STUFF
POLICE = _eq("amenity", "police")
EMERGENCY = _any(
    _not_in("emergency", ("no",)),
    _eq("amenity", "fire_station"),
)
COMMUNITY_ORGS = _any(
    _in("operator_type", ("community", "public", "private_non_profit")),
    _eq("operator", "community"),
)
EMBASSIES = _any(
    _eq("office", "diplomatic"),
    _in("diplomatic", ("embassy", "consulate", "honorary_consulate")),
)
ADVERTISING = _any(
    _present("advertising"),
    _eq("man_made", "advertising"),
)
POWER = _any(_present("power"), _present("power_supply"))
AMBIGUOUS_MAN_MADE = _eq("man_made", "yes")
WINDMILLS = _eq("man_made", "windmill")
TOWERS = _in(
    "man_made",
    (
        "tower",
        "water_tower",
        "communications_tower",
        "chimney",
        "mast",
        "lighthouse",
        "obelisk",
        "observatory",
    ),
)
BARRIERS = _present("barrier")
PUBLIC_ACCESS = _any(_eq("access", "public"), _eq("public", "yes"))
COVERED = _not_in("covered", ("no",))
UNCOVERED = _eq("covered", "no")
SMOKING_YES = _eq("smoking", "yes")
SMOKING_OUTSIDE = _eq("smoking", "outside")
SMOKING_NO = _eq("smoking", "no")
FEE_REQUIRED = _eq("fee", "yes")
RESERVATIONS = _in("reservation", ("yes", "recommended", "accepted"))
RESERVATION_REQUIRED = _eq("reservation", "required")
OPEN_24_7 = _eq("opening_hours", "24/7")
OPEN_SUNRISE_SUNSET = _eq("opening_hours", "sunrise-sunset")
SEASONAL = _any(
    _not_in("seasonal", ("no",)),
    _eq("intermittent", "yes"),
)
DRIVE_THROUGH = _any(
    _eq("drive_through", "yes"),
    _eq("drive_in", "yes"),
    _eq("service", "drive_through"),
)
DELIVERIES = _any(
    _in("delivery", ("yes", "only")),
    _in("takeaway", ("yes", "only")),
)
NO_DELIVERIES = _any(_eq("delivery", "no"), _eq("takeaway", "no"))
WOMEN_ONLY = _any(
    _all(_eq("female", "yes"), _eq("male", "no")),
    _eq("female", "only"),
)
MEN_ONLY = _any(
    _all(_eq("male", "yes"), _eq("female", "no")),
    _eq("male", "only"),
)
WHEELCHAIR_NO = _eq("wheelchair", "no")
WHEELCHAIR_YES = _in("wheelchair", ("yes", "designated", "limited"))

# --- Parks, nature, sports ------------------------------------------------

PARKS_PLAYGROUNDS = _in(
    "leisure",
    ("playground", "water_park", "common", "garden"),
)
NATURE = _any(
    _in(
        "landuse",
        ("forest", "meadow", "grass", "village_green", "recreation_ground"),
    ),
    _in(
        "natural",
        (
            "wood",
            "scrub",
            "heath",
            "grassland",
            "shrub",
            "shrubbery",
            "moor",
            "fell",
            "tundra",
        ),
    ),
    _in("leisure", ("park", "nature_reserve")),
)
WETLANDS = _eq("natural", "wetland")
WATER = _any(
    _in("natural", ("water", "bay", "strait")),
    _in("landuse", ("reservoir", "basin")),
    _present("water"),
    _eq("amenity", "watering_place"),
)
TREES = _any(
    _in("natural", ("tree", "tree_row")),
    _eq("denotation", "urban"),
)
BEACHES = _any(
    _eq("natural", "beach"),
    _in("leisure", ("beach_resort", "resort")),
)
NATURAL_FEATURES = _in(
    "natural",
    (
        "valley",
        "cliff",
        "rock",
        "bare_rock",
        "reef",
        "scree",
        "peak",
        "ridge",
        "hill",
        "volcano",
        "glacier",
        "cave_entrance",
        "stone",
        "sand",
        "shingle",
    ),
)
CAMPING = _any(
    _in(
        "tourism",
        (
            "camp_site",
            "camp_pitch",
            "alpine_hut",
            "wilderness_hut",
            "picnic_site",
        ),
    ),
    _in("building", ("hut", "cabin")),
    _eq("tents", "yes"),
)
CARAVAN_SITES = _any(
    _eq("tourism", "caravan_site"),
    _eq("caravans", "yes"),
)
FISHING = _any(_eq("leisure", "fishing"), _eq("shop", "fishing"))
WILDLIFE_HIDES = _any(
    _in("leisure", ("wildlife_hide", "bird_hide")),
    _eq("amenity", "hunting_stand"),
    _eq("tower_type", "observation"),
)

SPORTS_CENTER = _any(
    _in(
        "leisure",
        ("sports_centre", "sports_hall", "fitness_station", "fitness_centre", "track"),
    ),
    _eq("shop", "sports"),
    _eq("club", "sport"),
    _token("sport", ("athletics", "gymnastics", "multi", "fitness", "running")),
)
STADIUMS = _eq("leisure", "stadium")
SWIMMING_POOLS = _any(
    _eq("leisure", "swimming_pool"),
    _eq("amenity", "swimming_pool"),
)
GOLF = _any(_token("sport", ("golf",)), _eq("leisure", "golf_course"))
MINI_GOLF = _any(
    _eq("leisure", "miniature_golf"),
    _token("sport", ("miniature_golf",)),
)
BOWLING = _eq("leisure", "bowling_alley")
TEN_PIN = _token("sport", ("10pin",))
DANCING = _any(_eq("leisure", "dance"), _token("sport", ("dancing", "dance")))
BASEBALL = _token("sport", ("baseball",))
BASKETBALL = _token("sport", ("basketball",))
CLIMBING = _any(
    _token("sport", ("climbing", "climbing_adventure")),
    _eq("leisure", "climbing"),
)
CYCLING = _token("sport", ("cycling",))
HOCKEY = _token("sport", ("hockey", "field_hockey", "ice_hockey"))
HORSE_RIDING = _any(
    _token("sport", ("equestrian", "horse_racing")),
    _eq("leisure", "horse_riding"),
    _eq("horse", "yes"),
)
MOTOR_SPORTS = _token("sport", ("motor", "motocross", "karting", "paintball"))
RUGBY = _token(
    "sport",
    (
        "rugby",
        "rugby_union",
        "rugby_league",
        "australian_football",
        "american_football",
    ),
)
SHOOTING = _token("sport", ("shooting",))
SKATEBOARDING = _token("sport", ("skateboard", "skating", "roller_skating"))
SKIING = _token("sport", ("skiing",))
SOCCER = _token("sport", ("soccer", "football"))
SWIMMING = _token("sport", ("swimming",))
TABLE_TENNIS = _token("sport", ("table_tennis",))
TENNIS = _token("sport", ("tennis",))
VOLLEYBALL = _token("sport", ("volleyball", "beachvolleyball"))
GLIDING = _any(
    _eq("aerodrome_type", "gliding"),
    _token("sport", ("free_flying", "gliding")),
)

# --- Transport and access -------------------------------------------------

TRAINS = _in(
    "railway",
    ("rail", "light_rail", "subway", "tram", "narrow_gauge", "funicular", "monorail"),
)
TRAIN_STATIONS = _in(
    "railway",
    ("station", "halt", "tram_stop", "subway_entrance"),
)
BUSES = _any(
    _in("amenity", ("bus_stop", "bus_station")),
    _eq("highway", "bus_stop"),
    _eq("bus", "yes"),
)
PUBLIC_TRANSPORT = _any(
    _present("public_transport"),
    _eq("shelter_type", "public_transport"),
)
FERRIES = _any(
    _eq("amenity", "ferry_terminal"),
    _eq("ferry", "yes"),
)
PARKING = _any(
    _in("amenity", ("parking", "parking_space", "parking_entrance")),
    _all(_present("parking"), _not_in("parking", ("no",))),
)
MOTORCYCLE_PARKING = _eq("amenity", "motorcycle_parking")
BICYCLE_PARKING = _any(
    _eq("amenity", "bicycle_parking"),
    _present("bicycle_parking"),
)
BICYCLE_RENTAL = _in("amenity", ("bicycle_rental", "bicycle_library"))
BOAT_RENTAL = _eq("amenity", "boat_rental")

ACCESS_NO = _eq("access", "no")
ACCESS_PRIVATE = _eq("access", "private")
ACCESS_PERMIT = _eq("access", "permit")
ACCESS_CUSTOMERS = _eq("access", "customers")
ACCESS_DELIVERY = _eq("access", "delivery")
ACCESS_LICENSE = _eq("access", "license")
ACCESS_EXCLUSION_ZONE = _eq("access", "exclusion_zone")
FOOT_NO = _eq("foot", "no")
FOOT_PERMIT = _eq("foot", "permit")
FOOT_PRIVATE = _eq("foot", "private")
BICYCLE_NO = _eq("bicycle", "no")
BICYCLE_PRIVATE = _eq("bicycle", "private")
BICYCLE_PERMISSIVE = _in("bicycle", ("yes", "permissive", "designated"))
MOTOR_VEHICLE_PERMIT = _eq("motor_vehicle", "permit")
MOTOR_VEHICLE_DESIGNATED = _eq("motor_vehicle", "designated")
MOTORCAR_NO = _eq("motorcar", "no")
MOTORCYCLE_NO = _eq("motorcycle", "no")
HGV_NO = _eq("hgv", "no")
VEHICLE_PRIVATE = _eq("vehicle", "private")


# --- Layer list -----------------------------------------------------------

# These are the place/use categories that remove a building from the
# "Ambiguous Buildings" fallback. Attribute and access layers deliberately do
# not remove a building from the fallback.
_LAYER_DEFS_BEFORE_AMBIGUOUS_BUILDINGS: list[tuple[str, str, str, str]] = [
    # Buildings and land use
    ("osm_residential", "Residential", "Buildings", RESIDENTIAL),
    ("osm_offices", "Offices", "Buildings", OFFICES),
    ("osm_schools", "Schools", "Buildings", SCHOOLS),
    ("osm_higher_education", "Higher Education", "Buildings", HIGHER_EDUCATION),
    ("osm_hospitals", "Hospitals & Clinics", "Health", HOSPITALS),
    ("osm_dentists", "Dentists", "Health", DENTISTS),
    ("osm_pharmacies", "Pharmacies", "Health", PHARMACIES),
    ("osm_places_of_worship", "Places of Worship", "Buildings", WORSHIP),
    ("osm_hotels", "Hotels & Lodging", "Buildings", HOTELS),
    ("osm_industrial", "Industrial", "Buildings", INDUSTRIAL),
    ("osm_commercial_areas", "Commercial Areas", "Buildings", COMMERCIAL_AREAS),
    ("osm_retail_areas", "Retail Areas", "Buildings", RETAIL_AREAS),
    ("osm_construction", "Under Construction", "Buildings", CONSTRUCTION),
    ("osm_garages_sheds", "Garages & Sheds", "Buildings", GARAGES_SHEDS),
    ("osm_roofs", "Roofs", "Buildings", ROOFS),
    ("osm_bunkers", "Bunkers", "History", BUNKERS),
    ("osm_castles", "Castles & Palaces", "History", CASTLES),
    ("osm_forts_gates", "Forts & City Gates", "History", FORTS_GATES),
    ("osm_ruins", "Ruins", "History", RUINS),
    ("osm_monuments", "Monuments & Memorials", "History", MONUMENTS),
    ("osm_historic_sites", "Historic Sites", "History", HISTORIC_SITES),
    ("osm_abandoned", "Abandoned & Disused", "Buildings", ABANDONED),
    # Building height is its own slice of data, intentionally overlapping.
    ("osm_building_height_30m", "Buildings 30m+", "Building Height", HEIGHT_30M),
    ("osm_building_height_60m", "Buildings 60m+", "Building Height", HEIGHT_60M),
    ("osm_building_height_90m", "Buildings 90m+", "Building Height", HEIGHT_90M),
    # Food & drink
    ("osm_restaurants", "Restaurants", "Food & Drink", RESTAURANTS),
    (
        "osm_ambiguous_restaurants",
        "Ambiguous Restaurants",
        "Food & Drink",
        AMBIGUOUS_RESTAURANTS,
    ),
    ("osm_fast_food", "Fast Food", "Food & Drink", FAST_FOOD),
    ("osm_cafes", "Cafes", "Food & Drink", CAFES),
    ("osm_coffee_shops", "Coffee Shops", "Food & Drink", COFFEE_SHOPS),
    ("osm_bars", "Bars", "Food & Drink", BARS),
    ("osm_pubs", "Pubs", "Food & Drink", PUBS),
    ("osm_nightclubs", "Nightclubs", "Food & Drink", NIGHTCLUBS),
    ("osm_food_courts", "Food Courts", "Food & Drink", FOOD_COURTS),
    ("osm_ice_cream", "Ice Cream", "Food & Drink", ICE_CREAM),
    ("osm_vegetarian", "Vegetarian & Vegan", "Food & Drink", VEGETARIAN),
    # Shops
    ("osm_ambiguous_shops", "Ambiguous Shops", "Shops", AMBIGUOUS_SHOPS),
    ("osm_bakeries", "Bakeries", "Food & Drink", BAKERIES),
    ("osm_beverages", "Beverages & Juice", "Food & Drink", BEVERAGES),
    ("osm_butchers_dairy", "Butchers & Dairy", "Food & Drink", BUTCHERS_DAIRY),
    ("osm_convenience", "Convenience Stores", "Shops", CONVENIENCE),
    ("osm_deli_sandwich", "Delis & Sandwiches", "Food & Drink", DELI_SANDWICH),
    ("osm_dry_cleaning", "Dry Cleaning", "Shops", DRY_CLEANING),
    ("osm_fabric_craft", "Fabric & Handicrafts", "Shops", FABRIC_CRAFT),
    ("osm_florists", "Florists", "Shops", FLORISTS),
    ("osm_gas_stations", "Gas Stations", "Transport", GAS_STATIONS),
    ("osm_laundry", "Laundry", "Shops", LAUNDRY),
    ("osm_malls", "Malls & Department Stores", "Shops", MALLS),
    ("osm_fashion_beauty", "Fashion & Beauty Shops", "Shops", FASHION_BEAUTY),
    ("osm_massage", "Massage", "Shops", MASSAGE),
    ("osm_outdoor_shops", "Outdoor Shops", "Shops", OUTDOOR_SHOPS),
    ("osm_paint_shops", "Paint Shops", "Shops", PAINT_SHOPS),
    ("osm_secondhand", "Secondhand & Antiques", "Shops", SECONDHAND),
    ("osm_pawnbrokers", "Pawnbrokers", "Shops", PAWNBROKERS),
    ("osm_tattoo", "Tattoo Shops", "Shops", TATTOO),
    ("osm_travel_agencies", "Travel Agencies", "Shops", TRAVEL_AGENCIES),
    ("osm_wine_winery", "Wine & Wineries", "Food & Drink", WINE_WINERIES),
    ("osm_pets", "Pets", "Shops", PETS),
    ("osm_farms", "Farms", "Outdoors", FARMS),
    ("osm_libraries", "Libraries & Bookshops", "Community", LIBRARIES),
    ("osm_art_galleries", "Art & Galleries", "Community", ART_GALLERIES),
    # Community, services and culture
    ("osm_atms", "ATMs", "Services", ATMS),
    ("osm_banks", "Banks", "Services", BANKS),
    ("osm_benches", "Benches", "Community", BENCHES),
    ("osm_toilets", "Toilets", "Services", TOILETS),
    ("osm_customer_toilets", "Customer Toilets", "Services", CUSTOMER_TOILETS),
    ("osm_no_toilets", "No Toilets", "Services", NO_TOILETS),
    ("osm_drinking_water", "Drinking Water", "Services", DRINKING_WATER),
    ("osm_no_drinking_water", "No Drinking Water", "Services", NO_DRINKING_WATER),
    ("osm_showers", "Public Showers", "Services", SHOWERS),
    ("osm_public_baths", "Public Baths", "Services", PUBLIC_BATHS),
    ("osm_sauna_springs", "Saunas & Hot Springs", "Outdoors", SAUNA_SPRINGS),
    ("osm_internet_cafes", "Internet Cafes", "Services", INTERNET_CAFES),
    ("osm_cinemas", "Cinemas", "Community", CINEMAS),
    ("osm_casinos", "Casinos", "Community", CASINOS),
    ("osm_events_venues", "Event Venues", "Community", EVENTS_VENUES),
    ("osm_museums", "Museums", "History", MUSEUMS),
    ("osm_aquariums", "Aquariums", "Outdoors", AQUARIUMS),
    ("osm_theme_parks", "Theme Parks & Zoos", "Outdoors", THEME_PARKS),
    ("osm_viewpoints", "Viewpoints", "Outdoors", VIEWPOINTS),
    ("osm_tourist_info", "Tourist Information", "Services", TOURIST_INFO),
    ("osm_ambiguous_tourism", "Ambiguous Tourism", "Tourism", AMBIGUOUS_TOURISM),
    ("osm_free_wifi", "Free WiFi", "Services", FREE_WIFI),
    ("osm_firepits_bbq", "Firepits & BBQs", "Outdoors", FIREPITS_BBQ),
    ("osm_outdoor_seating", "Outdoor Seating", "Outdoors", OUTDOOR_SEATING),
    ("osm_police", "Police Stations", "Services", POLICE),
    ("osm_emergency", "Emergency Services", "Services", EMERGENCY),
    ("osm_community_orgs", "Community Organisations", "Community", COMMUNITY_ORGS),
    ("osm_embassies", "Embassies & Consulates", "Services", EMBASSIES),
    ("osm_advertising", "Advertising", "Other", ADVERTISING),
    ("osm_power", "Power Infrastructure", "Other", POWER),
    ("osm_ambiguous_man_made", "Ambiguous Man-made", "Other", AMBIGUOUS_MAN_MADE),
    ("osm_windmills", "Windmills", "History", WINDMILLS),
    ("osm_towers", "Towers & Masts", "Other", TOWERS),
    ("osm_barriers", "Barriers & Walls", "Other", BARRIERS),
    ("osm_public_access", "Public Access", "Access & Restrictions", PUBLIC_ACCESS),
    # Outdoor and sports
    ("osm_parks_playgrounds", "Parks & Playgrounds", "Outdoors", PARKS_PLAYGROUNDS),
    ("osm_ambiguous_leisure", "Ambiguous Leisure", "Outdoors", _eq("leisure", "yes")),
    ("osm_nature", "Nature", "Outdoors", NATURE),
    ("osm_wetlands", "Wetlands", "Outdoors", WETLANDS),
    ("osm_water", "Water", "Outdoors", WATER),
    ("osm_trees", "Trees", "Outdoors", TREES),
    ("osm_beaches", "Beaches", "Outdoors", BEACHES),
    ("osm_natural_features", "Natural Features", "Outdoors", NATURAL_FEATURES),
    ("osm_camping", "Camping", "Outdoors", CAMPING),
    ("osm_caravan_sites", "Caravan Sites", "Outdoors", CARAVAN_SITES),
    ("osm_fishing", "Fishing", "Outdoors", FISHING),
    ("osm_wildlife_hides", "Wildlife Hides", "Outdoors", WILDLIFE_HIDES),
    ("osm_sports_center", "Sports Centres", "Sports", SPORTS_CENTER),
    ("osm_stadiums", "Stadiums", "Sports", STADIUMS),
    ("osm_swimming_pools", "Swimming Pools", "Sports", SWIMMING_POOLS),
    ("osm_golf", "Golf", "Sports", GOLF),
    ("osm_mini_golf", "Mini Golf", "Sports", MINI_GOLF),
    ("osm_bowling", "Bowling", "Sports", BOWLING),
    ("osm_ten_pin", "10-Pin Bowling", "Sports", TEN_PIN),
    ("osm_dancing", "Dancing", "Sports", DANCING),
    ("osm_baseball", "Baseball", "Sports", BASEBALL),
    ("osm_basketball", "Basketball", "Sports", BASKETBALL),
    ("osm_climbing", "Climbing", "Sports", CLIMBING),
    ("osm_cycling", "Cycling", "Sports", CYCLING),
    ("osm_hockey", "Hockey", "Sports", HOCKEY),
    ("osm_horse_riding", "Horse Riding", "Sports", HORSE_RIDING),
    ("osm_motor_sports", "Motorsports & Paintball", "Sports", MOTOR_SPORTS),
    ("osm_rugby", "Rugby", "Sports", RUGBY),
    ("osm_shooting", "Shooting", "Sports", SHOOTING),
    ("osm_skateboarding", "Skateboarding", "Sports", SKATEBOARDING),
    ("osm_skiing", "Skiing", "Sports", SKIING),
    ("osm_soccer", "Soccer", "Sports", SOCCER),
    ("osm_swimming", "Swimming", "Sports", SWIMMING),
    ("osm_table_tennis", "Table Tennis", "Sports", TABLE_TENNIS),
    ("osm_tennis", "Tennis", "Sports", TENNIS),
    ("osm_volleyball", "Volleyball", "Sports", VOLLEYBALL),
    ("osm_gliding", "Gliding & Free Flying", "Sports", GLIDING),
    # Transport
    ("osm_trains", "Trains", "Transport", TRAINS),
    ("osm_train_stations", "Train Stations", "Transport", TRAIN_STATIONS),
    ("osm_buses", "Buses", "Transport", BUSES),
    ("osm_public_transport", "Public Transport Stops", "Transport", PUBLIC_TRANSPORT),
    ("osm_ferries", "Ferry Terminals", "Transport", FERRIES),
    ("osm_parking", "Parking", "Transport", PARKING),
    ("osm_motorcycle_parking", "Motorcycle Parking", "Transport", MOTORCYCLE_PARKING),
    ("osm_bicycle_parking", "Bicycle Parking", "Transport", BICYCLE_PARKING),
    ("osm_bicycle_rental", "Bicycle Rental", "Transport", BICYCLE_RENTAL),
    ("osm_boat_rental", "Boat Rental", "Transport", BOAT_RENTAL),
    # Workplaces and trades
    (
        "osm_craft_blacksmith",
        "Blacksmiths",
        "Work & Trades",
        _eq("craft", "blacksmith"),
    ),
    ("osm_craft_carpenter", "Carpenters", "Work & Trades", _eq("craft", "carpenter")),
    (
        "osm_craft_electrician",
        "Electricians",
        "Work & Trades",
        _eq("craft", "electrician"),
    ),
    ("osm_craft_glazier", "Glaziers", "Work & Trades", _eq("craft", "glaziery")),
    ("osm_craft_hvac", "HVAC Technicians", "Work & Trades", _eq("craft", "hvac")),
    (
        "osm_craft_metal",
        "Metalworkers",
        "Work & Trades",
        _eq("craft", "metal_construction"),
    ),
    ("osm_craft_plumber", "Plumbers", "Work & Trades", _eq("craft", "plumber")),
    ("osm_craft_sawmill", "Sawmills", "Work & Trades", _eq("craft", "sawmill")),
    (
        "osm_craft_window",
        "Window Makers",
        "Work & Trades",
        _eq("craft", "window_construction"),
    ),
    # Places
    ("osm_place_city", "Cities", "Places", _eq("place", "city")),
    ("osm_place_town", "Towns", "Places", _eq("place", "town")),
    ("osm_place_village", "Villages", "Places", _eq("place", "village")),
    ("osm_place_hamlet", "Hamlets", "Places", _eq("place", "hamlet")),
    ("osm_place_suburb", "Suburbs", "Places", _eq("place", "suburb")),
    ("osm_place_quarter", "Quarters", "Places", _eq("place", "quarter")),
    (
        "osm_place_neighbourhood",
        "Neighbourhoods",
        "Places",
        _eq("place", "neighbourhood"),
    ),
    ("osm_place_square", "Squares", "Places", _eq("place", "square")),
    (
        "osm_place_isolated_dwelling",
        "Isolated Dwellings",
        "Places",
        _eq("place", "isolated_dwelling"),
    ),
    ("osm_place_island", "Islands", "Places", _eq("place", "island")),
    ("osm_place_islet", "Islets", "Places", _eq("place", "islet")),
    # Attributes, conditions, and restrictions
    ("osm_covered", "Covered", "Attributes", COVERED),
    ("osm_uncovered", "Uncovered", "Attributes", UNCOVERED),
    ("osm_smoking_yes", "Smoking Allowed", "Attributes", SMOKING_YES),
    ("osm_smoking_outside", "Smoking Outside", "Attributes", SMOKING_OUTSIDE),
    ("osm_smoking_no", "No Smoking", "Attributes", SMOKING_NO),
    ("osm_fee_required", "Fee Required", "Attributes", FEE_REQUIRED),
    ("osm_reservations", "Reservations Available", "Attributes", RESERVATIONS),
    (
        "osm_reservation_required",
        "Reservation Required",
        "Attributes",
        RESERVATION_REQUIRED,
    ),
    ("osm_open_24_7", "Open 24/7", "Attributes", OPEN_24_7),
    (
        "osm_open_sunrise_sunset",
        "Open Sunrise to Sunset",
        "Attributes",
        OPEN_SUNRISE_SUNSET,
    ),
    ("osm_seasonal", "Seasonal & Intermittent", "Attributes", SEASONAL),
    ("osm_drive_through", "Drive-through", "Attributes", DRIVE_THROUGH),
    ("osm_deliveries", "Delivery & Takeaway", "Attributes", DELIVERIES),
    ("osm_no_deliveries", "No Delivery & Takeaway", "Attributes", NO_DELIVERIES),
    ("osm_women_only", "Women Only", "Attributes", WOMEN_ONLY),
    ("osm_men_only", "Men Only", "Attributes", MEN_ONLY),
    (
        "osm_wheelchair_no",
        "No Wheelchair Access",
        "Access & Restrictions",
        WHEELCHAIR_NO,
    ),
    (
        "osm_wheelchair_yes",
        "Wheelchair Accessible",
        "Access & Restrictions",
        WHEELCHAIR_YES,
    ),
    ("osm_access_no", "No Access", "Access & Restrictions", ACCESS_NO),
    ("osm_access_private", "Private Access", "Access & Restrictions", ACCESS_PRIVATE),
    ("osm_access_permit", "Permit Required", "Access & Restrictions", ACCESS_PERMIT),
    (
        "osm_access_customers",
        "Customers Only",
        "Access & Restrictions",
        ACCESS_CUSTOMERS,
    ),
    (
        "osm_access_delivery",
        "Delivery Access",
        "Access & Restrictions",
        ACCESS_DELIVERY,
    ),
    ("osm_access_license", "License Required", "Access & Restrictions", ACCESS_LICENSE),
    (
        "osm_access_exclusion_zone",
        "Restricted Zone",
        "Access & Restrictions",
        ACCESS_EXCLUSION_ZONE,
    ),
    ("osm_foot_no", "No Foot Access", "Access & Restrictions", FOOT_NO),
    ("osm_foot_permit", "Foot Access by Permit", "Access & Restrictions", FOOT_PERMIT),
    ("osm_foot_private", "Private Foot Access", "Access & Restrictions", FOOT_PRIVATE),
    ("osm_bicycle_no", "No Bicycles", "Access & Restrictions", BICYCLE_NO),
    (
        "osm_bicycle_private",
        "Private Bicycle Access",
        "Access & Restrictions",
        BICYCLE_PRIVATE,
    ),
    (
        "osm_bicycle_permissive",
        "Bicycles Permitted",
        "Access & Restrictions",
        BICYCLE_PERMISSIVE,
    ),
    (
        "osm_motor_vehicle_permit",
        "Motor Vehicle by Permit",
        "Access & Restrictions",
        MOTOR_VEHICLE_PERMIT,
    ),
    (
        "osm_motor_vehicle_designated",
        "Motor Vehicles Designated",
        "Access & Restrictions",
        MOTOR_VEHICLE_DESIGNATED,
    ),
    ("osm_motorcar_no", "No Cars", "Access & Restrictions", MOTORCAR_NO),
    ("osm_motorcycle_no", "No Motorcycles", "Access & Restrictions", MOTORCYCLE_NO),
    ("osm_hgv_no", "No Trucks", "Access & Restrictions", HGV_NO),
    (
        "osm_vehicle_private",
        "Private Vehicles Only",
        "Access & Restrictions",
        VEHICLE_PRIVATE,
    ),
]

# Add cuisine layers.
_LAYER_DEFS_BEFORE_AMBIGUOUS_BUILDINGS.extend(
    (
        name,
        label,
        "Food & Drink",
        _any(_token("cuisine", tokens), _eq("shop", "seafood"))
        if name == "osm_cuisine_seafood"
        else _token("cuisine", tokens),
    )
    for name, label, tokens in CUISINE_SPECS
)

# Add religion layers next to Places of Worship.
_LAYER_DEFS_BEFORE_AMBIGUOUS_BUILDINGS.extend(
    (
        name,
        label,
        "Buildings",
        _token("religion", tokens),
    )
    for name, label, tokens in RELIGION_LAYERS
)

_REMOVED_LAYER_NAMES = {
    "osm_internet_cafes",
    "osm_craft_window",
    "osm_smoking_yes",
    "osm_motorcycle_no",
    "osm_motorcycle_parking",
    "osm_place_quarter",
    "osm_men_only",
    "osm_women_only",
    "osm_place_city",
    "osm_foot_permit",
}
_LAYER_DEFS_BEFORE_AMBIGUOUS_BUILDINGS = [
    entry
    for entry in _LAYER_DEFS_BEFORE_AMBIGUOUS_BUILDINGS
    if entry[0] not in _REMOVED_LAYER_NAMES
]

# Ambiguous Buildings excludes every place/use layer, including Ambiguous Shops
# and specific shop layers. Attribute/access layers do not make a building
# ambiguous on their own.
_AMBIGUOUS_BUILDING_EXCLUDED_CATEGORIES = {
    "Buildings",
    "Health",
    "Food & Drink",
    "Shops",
    "Community",
    "Outdoors",
    "Sports",
    "Transport",
    "Places",
    "History",
    "Work & Trades",
    "Tourism",
    "Services",
    "Other",
}
_EXCLUSION_PREDICATES = [
    where
    for _name, _label, category, where in _LAYER_DEFS_BEFORE_AMBIGUOUS_BUILDINGS
    if category in _AMBIGUOUS_BUILDING_EXCLUDED_CATEGORIES
]
AMBIGUOUS_BUILDINGS = _all(
    _present("building"),
    _not(_any(*_EXCLUSION_PREDICATES)),
)

LAYER_SPECS: tuple[LayerSpec, ...] = tuple(
    LayerSpec(name, label, category, where)
    for name, label, category, where in [
        (
            "osm_ambiguous_buildings",
            "Ambiguous Buildings",
            "Buildings",
            AMBIGUOUS_BUILDINGS,
        ),
        *_LAYER_DEFS_BEFORE_AMBIGUOUS_BUILDINGS,
    ]
)


def layer_catalog_payload() -> dict[str, object]:
    return {
        "tag_fields": list(OSM_TAG_FIELDS),
        "layers": [
            {
                "name": spec.name,
                "label": spec.label,
                "category": spec.category,
                "where": str(spec.where),
                "expr": spec.where.node,
            }
            for spec in LAYER_SPECS
        ],
    }
