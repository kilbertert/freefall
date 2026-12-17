//! `open "<target>"` target resolution, strict URL/mailto validation,
//! bare-domain `https://` promotion, Windows known folders, installed app
//! discovery, and Private/Background/Drive/Dry-run mode policy.
//!
//! Pure and OS-neutral so every rule and edge case is tested on any OS. The
//! real Windows filesystem, Registry, Start Menu `.lnk` and `ShellExecuteExW`
//! calls live in `crate::win::open`.

use std::collections::BTreeMap;

use freefall_client_core::protocol::Mode;

/// Maximum length of an `open` target / URL, matching `OpenTarget.swift` and `open_links.py`.
pub const MAX_OPEN_CHARS: usize = 200;

/// Guide mode refusal string, matching `Executor.guideRefusal`.
pub const GUIDE_REFUSAL: &str = "guide_mode: Guide never acts; point, circle or say instead";

/// IANA root-zone ASCII top-level domains (synced with `src/freefall/tlds.py`).
/// Kept sorted for O(log N) binary search with zero allocations.
pub const IANA_TLDS: &[&str] = &[
    "aaa",
    "aarp",
    "abb",
    "abbott",
    "abbvie",
    "abc",
    "able",
    "abogado",
    "abudhabi",
    "ac",
    "academy",
    "accenture",
    "accountant",
    "accountants",
    "aco",
    "actor",
    "ad",
    "ads",
    "adult",
    "ae",
    "aeg",
    "aero",
    "aetna",
    "af",
    "afl",
    "africa",
    "ag",
    "agakhan",
    "agency",
    "ai",
    "aig",
    "airbus",
    "airforce",
    "airtel",
    "akdn",
    "al",
    "alibaba",
    "alipay",
    "allfinanz",
    "allstate",
    "ally",
    "alsace",
    "alstom",
    "am",
    "amazon",
    "americanexpress",
    "americanfamily",
    "amex",
    "amfam",
    "amica",
    "amsterdam",
    "analytics",
    "android",
    "anquan",
    "anz",
    "ao",
    "aol",
    "apartments",
    "app",
    "apple",
    "aq",
    "aquarelle",
    "ar",
    "arab",
    "aramco",
    "archi",
    "army",
    "arpa",
    "art",
    "arte",
    "as",
    "asda",
    "asia",
    "associates",
    "at",
    "athleta",
    "attorney",
    "au",
    "auction",
    "audi",
    "audible",
    "audio",
    "auspost",
    "author",
    "auto",
    "autos",
    "aw",
    "aws",
    "ax",
    "axa",
    "az",
    "azure",
    "ba",
    "baby",
    "baidu",
    "banamex",
    "band",
    "bank",
    "bar",
    "barcelona",
    "barclaycard",
    "barclays",
    "barefoot",
    "bargains",
    "baseball",
    "basketball",
    "bauhaus",
    "bayern",
    "bb",
    "bbc",
    "bbt",
    "bbva",
    "bcg",
    "bcn",
    "bd",
    "be",
    "beats",
    "beauty",
    "beer",
    "berlin",
    "best",
    "bestbuy",
    "bet",
    "bf",
    "bg",
    "bh",
    "bharti",
    "bi",
    "bible",
    "bid",
    "bike",
    "bing",
    "bingo",
    "bio",
    "biz",
    "bj",
    "black",
    "blackfriday",
    "blockbuster",
    "blog",
    "bloomberg",
    "blue",
    "bm",
    "bms",
    "bmw",
    "bn",
    "bnpparibas",
    "bo",
    "boats",
    "boehringer",
    "bofa",
    "bom",
    "bond",
    "boo",
    "book",
    "booking",
    "bosch",
    "bostik",
    "boston",
    "bot",
    "boutique",
    "box",
    "br",
    "bradesco",
    "bridgestone",
    "broadway",
    "broker",
    "brother",
    "brussels",
    "bs",
    "bt",
    "build",
    "builders",
    "business",
    "buy",
    "buzz",
    "bv",
    "bw",
    "by",
    "bz",
    "bzh",
    "ca",
    "cab",
    "cafe",
    "cal",
    "call",
    "calvinklein",
    "cam",
    "camera",
    "camp",
    "canon",
    "capetown",
    "capital",
    "capitalone",
    "car",
    "caravan",
    "cards",
    "care",
    "career",
    "careers",
    "cars",
    "casa",
    "case",
    "cash",
    "casino",
    "cat",
    "catering",
    "catholic",
    "cba",
    "cbn",
    "cbre",
    "cc",
    "cd",
    "center",
    "ceo",
    "cern",
    "cf",
    "cfa",
    "cfd",
    "cg",
    "ch",
    "chanel",
    "channel",
    "charity",
    "chase",
    "chat",
    "cheap",
    "chintai",
    "christmas",
    "chrome",
    "church",
    "ci",
    "cipriani",
    "circle",
    "cisco",
    "citadel",
    "citi",
    "citic",
    "city",
    "ck",
    "cl",
    "claims",
    "cleaning",
    "click",
    "clinic",
    "clinique",
    "clothing",
    "cloud",
    "club",
    "clubmed",
    "cm",
    "cn",
    "co",
    "coach",
    "codes",
    "coffee",
    "college",
    "cologne",
    "com",
    "commbank",
    "community",
    "company",
    "compare",
    "computer",
    "comsec",
    "condos",
    "construction",
    "consulting",
    "contact",
    "contractors",
    "cooking",
    "cool",
    "coop",
    "corsica",
    "country",
    "coupon",
    "coupons",
    "courses",
    "cpa",
    "cr",
    "credit",
    "creditcard",
    "creditunion",
    "cricket",
    "crown",
    "crs",
    "cruise",
    "cruises",
    "cu",
    "cuisinella",
    "cv",
    "cw",
    "cx",
    "cy",
    "cymru",
    "cyou",
    "cz",
    "dad",
    "dance",
    "data",
    "date",
    "dating",
    "datsun",
    "day",
    "dclk",
    "dds",
    "de",
    "deal",
    "dealer",
    "deals",
    "degree",
    "delivery",
    "dell",
    "deloitte",
    "delta",
    "democrat",
    "dental",
    "dentist",
    "desi",
    "design",
    "dev",
    "dhl",
    "diamonds",
    "diet",
    "digital",
    "direct",
    "directory",
    "discount",
    "discover",
    "dish",
    "diy",
    "dj",
    "dk",
    "dm",
    "dnp",
    "do",
    "docs",
    "doctor",
    "dog",
    "domains",
    "dot",
    "download",
    "drive",
    "dtv",
    "dubai",
    "dupont",
    "durban",
    "dvag",
    "dvr",
    "dz",
    "earth",
    "eat",
    "ec",
    "eco",
    "edeka",
    "edu",
    "education",
    "ee",
    "eg",
    "email",
    "emerck",
    "energy",
    "engineer",
    "engineering",
    "enterprises",
    "epson",
    "equipment",
    "er",
    "ericsson",
    "erni",
    "es",
    "esq",
    "estate",
    "et",
    "eu",
    "eurovision",
    "eus",
    "events",
    "exchange",
    "expert",
    "exposed",
    "express",
    "extraspace",
    "fage",
    "fail",
    "fairwinds",
    "faith",
    "family",
    "fan",
    "fans",
    "farm",
    "farmers",
    "fashion",
    "fast",
    "fedex",
    "feedback",
    "ferrari",
    "ferrero",
    "fi",
    "fidelity",
    "fido",
    "film",
    "final",
    "finance",
    "financial",
    "fire",
    "firestone",
    "firmdale",
    "fish",
    "fishing",
    "fit",
    "fitness",
    "fj",
    "fk",
    "flickr",
    "flights",
    "flir",
    "florist",
    "flowers",
    "fly",
    "fm",
    "fo",
    "foo",
    "food",
    "football",
    "ford",
    "forex",
    "forsale",
    "forum",
    "foundation",
    "fox",
    "fr",
    "free",
    "fresenius",
    "frl",
    "frogans",
    "frontier",
    "ftr",
    "fujitsu",
    "fun",
    "fund",
    "furniture",
    "futbol",
    "fyi",
    "ga",
    "gal",
    "gallery",
    "gallo",
    "gallup",
    "game",
    "games",
    "gap",
    "garden",
    "gay",
    "gb",
    "gbiz",
    "gd",
    "gdn",
    "ge",
    "gea",
    "gent",
    "genting",
    "george",
    "gf",
    "gg",
    "ggee",
    "gh",
    "gi",
    "gift",
    "gifts",
    "gives",
    "giving",
    "gl",
    "glass",
    "gle",
    "global",
    "globo",
    "gm",
    "gmail",
    "gmbh",
    "gmo",
    "gmx",
    "gn",
    "godaddy",
    "gold",
    "goldpoint",
    "golf",
    "goodyear",
    "goog",
    "google",
    "gop",
    "got",
    "gov",
    "gp",
    "gq",
    "gr",
    "grainger",
    "graphics",
    "gratis",
    "green",
    "gripe",
    "grocery",
    "group",
    "gs",
    "gt",
    "gu",
    "gucci",
    "guge",
    "guide",
    "guitars",
    "guru",
    "gw",
    "gy",
    "hair",
    "hamburg",
    "hangout",
    "haus",
    "hbo",
    "hdfc",
    "hdfcbank",
    "health",
    "healthcare",
    "help",
    "here",
    "hermes",
    "hiphop",
    "hisamitsu",
    "hitachi",
    "hiv",
    "hk",
    "hkt",
    "hm",
    "hn",
    "hockey",
    "holdings",
    "holiday",
    "homedepot",
    "homegoods",
    "homes",
    "homesense",
    "honda",
    "horse",
    "hospital",
    "host",
    "hosting",
    "hot",
    "hotels",
    "hotmail",
    "house",
    "how",
    "hr",
    "hsbc",
    "ht",
    "hu",
    "hughes",
    "hyatt",
    "hyundai",
    "ibm",
    "icbc",
    "ice",
    "icu",
    "id",
    "ie",
    "ieee",
    "ifm",
    "ikano",
    "il",
    "im",
    "imamat",
    "imdb",
    "immo",
    "immobilien",
    "in",
    "inc",
    "industries",
    "infiniti",
    "info",
    "ing",
    "ink",
    "institute",
    "insurance",
    "insure",
    "int",
    "international",
    "intuit",
    "investments",
    "io",
    "ipiranga",
    "iq",
    "ir",
    "irish",
    "is",
    "ismaili",
    "ist",
    "istanbul",
    "it",
    "itau",
    "itv",
    "jaguar",
    "java",
    "jcb",
    "je",
    "jeep",
    "jetzt",
    "jewelry",
    "jio",
    "jll",
    "jm",
    "jmp",
    "jnj",
    "jo",
    "jobs",
    "joburg",
    "jot",
    "joy",
    "jp",
    "jpmorgan",
    "jprs",
    "juegos",
    "kaufen",
    "kddi",
    "ke",
    "kerryhotels",
    "kerryproperties",
    "kfh",
    "kg",
    "kh",
    "ki",
    "kia",
    "kids",
    "kim",
    "kindle",
    "kitchen",
    "kiwi",
    "km",
    "kn",
    "koeln",
    "komatsu",
    "kosher",
    "kp",
    "kpmg",
    "kpn",
    "kr",
    "krd",
    "kred",
    "kuokgroup",
    "kw",
    "ky",
    "kyoto",
    "kz",
    "la",
    "lacaixa",
    "lamborghini",
    "lamer",
    "land",
    "landrover",
    "lanxess",
    "lasalle",
    "lat",
    "latino",
    "latrobe",
    "law",
    "lawyer",
    "lb",
    "lc",
    "lds",
    "lease",
    "leclerc",
    "lefrak",
    "legal",
    "lego",
    "lexus",
    "lgbt",
    "li",
    "lidl",
    "life",
    "lifeinsurance",
    "lifestyle",
    "lighting",
    "like",
    "lilly",
    "limited",
    "limo",
    "lincoln",
    "link",
    "live",
    "living",
    "lk",
    "llc",
    "llp",
    "loan",
    "loans",
    "locker",
    "locus",
    "lol",
    "london",
    "lotte",
    "lotto",
    "love",
    "lpl",
    "lplfinancial",
    "lr",
    "ls",
    "lt",
    "ltd",
    "ltda",
    "lu",
    "lundbeck",
    "luxe",
    "luxury",
    "lv",
    "ly",
    "ma",
    "madrid",
    "maif",
    "maison",
    "makeup",
    "man",
    "management",
    "mango",
    "map",
    "market",
    "marketing",
    "markets",
    "marriott",
    "marshalls",
    "mattel",
    "mba",
    "mc",
    "mckinsey",
    "md",
    "me",
    "med",
    "media",
    "meet",
    "melbourne",
    "meme",
    "memorial",
    "men",
    "menu",
    "merck",
    "merckmsd",
    "mg",
    "mh",
    "miami",
    "microsoft",
    "mil",
    "mini",
    "mint",
    "mit",
    "mitsubishi",
    "mk",
    "ml",
    "mlb",
    "mls",
    "mm",
    "mma",
    "mn",
    "mo",
    "mobi",
    "mobile",
    "moda",
    "moe",
    "moi",
    "mom",
    "monash",
    "money",
    "monster",
    "mormon",
    "mortgage",
    "moscow",
    "moto",
    "motorcycles",
    "mov",
    "movie",
    "mp",
    "mq",
    "mr",
    "ms",
    "msd",
    "mt",
    "mtn",
    "mtr",
    "mu",
    "museum",
    "music",
    "mv",
    "mw",
    "mx",
    "my",
    "mz",
    "na",
    "nab",
    "nagoya",
    "name",
    "navy",
    "nba",
    "nc",
    "ne",
    "nec",
    "net",
    "netbank",
    "netflix",
    "network",
    "neustar",
    "new",
    "news",
    "next",
    "nextdirect",
    "nexus",
    "nf",
    "nfl",
    "ng",
    "ngo",
    "nhk",
    "ni",
    "nico",
    "nike",
    "nikon",
    "ninja",
    "nissan",
    "nissay",
    "nl",
    "no",
    "nokia",
    "norton",
    "now",
    "nowruz",
    "nowtv",
    "np",
    "nr",
    "nra",
    "nrw",
    "ntt",
    "nu",
    "nyc",
    "nz",
    "obi",
    "observer",
    "office",
    "okinawa",
    "olayan",
    "olayangroup",
    "ollo",
    "om",
    "omega",
    "one",
    "ong",
    "onl",
    "online",
    "ooo",
    "open",
    "oracle",
    "orange",
    "org",
    "organic",
    "origins",
    "osaka",
    "otsuka",
    "ott",
    "ovh",
    "pa",
    "page",
    "panasonic",
    "paris",
    "pars",
    "partners",
    "parts",
    "party",
    "pay",
    "pccw",
    "pe",
    "pet",
    "pf",
    "pfizer",
    "pg",
    "ph",
    "pharmacy",
    "phd",
    "philips",
    "phone",
    "photo",
    "photography",
    "photos",
    "physio",
    "pics",
    "pictet",
    "pictures",
    "pid",
    "pin",
    "ping",
    "pink",
    "pioneer",
    "pizza",
    "pk",
    "pl",
    "place",
    "play",
    "playstation",
    "plumbing",
    "plus",
    "pm",
    "pn",
    "pnc",
    "pohl",
    "poker",
    "politie",
    "porn",
    "post",
    "pr",
    "praxi",
    "press",
    "prime",
    "pro",
    "prod",
    "productions",
    "prof",
    "progressive",
    "promo",
    "properties",
    "property",
    "protection",
    "pru",
    "prudential",
    "ps",
    "pt",
    "pub",
    "pw",
    "pwc",
    "py",
    "qa",
    "qpon",
    "quebec",
    "quest",
    "racing",
    "radio",
    "re",
    "read",
    "realestate",
    "realtor",
    "realty",
    "recipes",
    "red",
    "redumbrella",
    "rehab",
    "reise",
    "reisen",
    "reit",
    "reliance",
    "ren",
    "rent",
    "rentals",
    "repair",
    "report",
    "republican",
    "rest",
    "restaurant",
    "review",
    "reviews",
    "rexroth",
    "rich",
    "richardli",
    "ricoh",
    "ril",
    "rio",
    "rip",
    "ro",
    "rocks",
    "rodeo",
    "rogers",
    "room",
    "rs",
    "rsvp",
    "ru",
    "rugby",
    "ruhr",
    "run",
    "rw",
    "rwe",
    "ryukyu",
    "sa",
    "saarland",
    "safe",
    "safety",
    "sakura",
    "sale",
    "salon",
    "samsclub",
    "samsung",
    "sandvik",
    "sandvikcoromant",
    "sanofi",
    "sap",
    "sarl",
    "sas",
    "save",
    "saxo",
    "sb",
    "sbi",
    "sbs",
    "sc",
    "scb",
    "schaeffler",
    "schmidt",
    "scholarships",
    "school",
    "schule",
    "schwarz",
    "science",
    "scot",
    "sd",
    "se",
    "search",
    "seat",
    "secure",
    "security",
    "seek",
    "select",
    "sener",
    "services",
    "seven",
    "sew",
    "sex",
    "sexy",
    "sfr",
    "sg",
    "sh",
    "shangrila",
    "sharp",
    "shell",
    "shia",
    "shiksha",
    "shoes",
    "shop",
    "shopping",
    "shouji",
    "show",
    "si",
    "silk",
    "sina",
    "singles",
    "site",
    "sj",
    "sk",
    "ski",
    "skin",
    "sky",
    "skype",
    "sl",
    "sling",
    "sm",
    "smart",
    "smile",
    "sn",
    "sncf",
    "so",
    "soccer",
    "social",
    "softbank",
    "software",
    "sohu",
    "solar",
    "solutions",
    "song",
    "sony",
    "soy",
    "spa",
    "space",
    "sport",
    "spot",
    "sr",
    "srl",
    "ss",
    "st",
    "stada",
    "staples",
    "star",
    "statebank",
    "statefarm",
    "stc",
    "stcgroup",
    "stockholm",
    "storage",
    "store",
    "stream",
    "studio",
    "study",
    "style",
    "su",
    "sucks",
    "supplies",
    "supply",
    "support",
    "surf",
    "surgery",
    "suzuki",
    "sv",
    "swatch",
    "swiss",
    "sx",
    "sy",
    "sydney",
    "systems",
    "sz",
    "tab",
    "taipei",
    "talk",
    "taobao",
    "target",
    "tatamotors",
    "tatar",
    "tattoo",
    "tax",
    "taxi",
    "tc",
    "tci",
    "td",
    "tdk",
    "team",
    "tech",
    "technology",
    "tel",
    "temasek",
    "tennis",
    "teva",
    "tf",
    "tg",
    "th",
    "thd",
    "theater",
    "theatre",
    "tiaa",
    "tickets",
    "tienda",
    "tips",
    "tires",
    "tirol",
    "tj",
    "tjmaxx",
    "tjx",
    "tk",
    "tkmaxx",
    "tl",
    "tm",
    "tmall",
    "tn",
    "to",
    "today",
    "tokyo",
    "tools",
    "top",
    "toray",
    "toshiba",
    "total",
    "tours",
    "town",
    "toyota",
    "toys",
    "tr",
    "trade",
    "trading",
    "training",
    "travel",
    "travelers",
    "travelersinsurance",
    "trust",
    "trv",
    "tt",
    "tube",
    "tui",
    "tunes",
    "tushu",
    "tv",
    "tvs",
    "tw",
    "tz",
    "ua",
    "ubank",
    "ubs",
    "ug",
    "uk",
    "unicom",
    "university",
    "uno",
    "uol",
    "ups",
    "us",
    "uy",
    "uz",
    "va",
    "vacations",
    "vana",
    "vanguard",
    "vc",
    "ve",
    "vegas",
    "ventures",
    "verisign",
    "versicherung",
    "vet",
    "vg",
    "vi",
    "viajes",
    "video",
    "vig",
    "viking",
    "villas",
    "vin",
    "vip",
    "virgin",
    "visa",
    "vision",
    "viva",
    "vivo",
    "vlaanderen",
    "vn",
    "vodka",
    "volvo",
    "vote",
    "voting",
    "voto",
    "voyage",
    "vu",
    "wales",
    "walmart",
    "walter",
    "wang",
    "wanggou",
    "watch",
    "watches",
    "weather",
    "weatherchannel",
    "web",
    "webcam",
    "weber",
    "website",
    "wed",
    "wedding",
    "weibo",
    "weir",
    "wf",
    "whoswho",
    "wien",
    "wiki",
    "williamhill",
    "win",
    "windows",
    "wine",
    "winners",
    "wme",
    "woodside",
    "work",
    "works",
    "world",
    "wow",
    "ws",
    "wtc",
    "wtf",
    "xbox",
    "xerox",
    "xin",
    "xxx",
    "xyz",
    "yachts",
    "yahoo",
    "yamaxun",
    "yandex",
    "ye",
    "yodobashi",
    "yoga",
    "yokohama",
    "you",
    "youtube",
    "yt",
    "yun",
    "za",
    "zappos",
    "zara",
    "zero",
    "zip",
    "zm",
    "zone",
    "zuerich",
    "zw",
];

/// What `open "<target>"` resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenTarget {
    /// An existing plain directory (never a file, executable, or shortcut).
    Folder { path: String },
    /// An installed or running Windows application.
    App { path: String, display_name: Option<String> },
    /// A validated `http`, `https`, or `mailto` URL, optionally pinned to a bound browser in Private mode.
    Link { url: String, browser: Option<String> },
}

impl OpenTarget {
    /// Wire `observed.open` category: `"app"`, `"folder"`, `"url"`, or `"draft"`.
    pub fn kind(&self) -> &'static str {
        match self {
            OpenTarget::Folder { .. } => "folder",
            OpenTarget::App { .. } => "app",
            OpenTarget::Link { url, .. } => {
                if url.to_ascii_lowercase().starts_with("mailto:") {
                    "draft"
                } else {
                    "url"
                }
            }
        }
    }
}

/// URL validation errors. A refused scheme NEVER falls through to app lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    SchemeRefused,
    InvalidUrl,
}

impl LinkError {
    pub fn code(self) -> &'static str {
        match self {
            LinkError::SchemeRefused => "open_scheme_refused",
            LinkError::InvalidUrl => "open_invalid_url",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            LinkError::SchemeRefused => "open_scheme_refused: use an HTTP or HTTPS link or a mailto draft",
            LinkError::InvalidUrl => "open_invalid_url: check the address and encode spaces as %20",
        }
    }
}

/// Complete error taxonomy for resolving and planning `open`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    Link(LinkError),
    NotFound,
    Ambiguous { matches: Vec<String> },
    OffTargetApp,
    GuideMode,
    Failed(String),
    Timeout,
}

impl OpenError {
    /// Exact wire error code/string for `computer.command.results.error`.
    pub fn wire_error(&self) -> String {
        match self {
            OpenError::Link(e) => e.code().to_string(),
            OpenError::NotFound => "open_not_found".to_string(),
            OpenError::Ambiguous { .. } => "open_not_found".to_string(),
            OpenError::OffTargetApp => "off_target_app".to_string(),
            OpenError::GuideMode => GUIDE_REFUSAL.to_string(),
            OpenError::Failed(_) => "open_failed".to_string(),
            OpenError::Timeout => "open_timeout".to_string(),
        }
    }
}

/// Windows known folders (populated via `SHGetKnownFolderPath` on Windows, or injected in tests).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownFolders {
    pub home: String,
    pub desktop: String,
    pub documents: String,
    pub downloads: String,
    pub pictures: String,
    pub music: String,
    pub videos: String,
    pub public: String,
    pub programs: String,
}

impl KnownFolders {
    /// Standard Windows layout derived from a user profile directory and Program Files directory.
    pub fn from_profile(home: &str, program_files: &str, public: &str) -> Self {
        let join = |sub: &str| {
            let trimmed = home.trim_end_matches(['\\', '/']);
            format!("{trimmed}\\{sub}")
        };
        KnownFolders {
            home: home.to_string(),
            desktop: join("Desktop"),
            documents: join("Documents"),
            downloads: join("Downloads"),
            pictures: join("Pictures"),
            music: join("Music"),
            videos: join("Videos"),
            public: public.to_string(),
            programs: program_files.to_string(),
        }
    }

    /// Look up a spoken folder name (case-insensitive).
    pub fn lookup(&self, spoken: &str) -> Option<&str> {
        let low = spoken.trim().to_ascii_lowercase();
        let trimmed = low.strip_suffix(" folder").unwrap_or(&low).trim();
        let path = match trimmed {
            "home" => self.home.as_str(),
            "desktop" => self.desktop.as_str(),
            "documents" => self.documents.as_str(),
            "downloads" => self.downloads.as_str(),
            "pictures" => self.pictures.as_str(),
            "music" => self.music.as_str(),
            "movies" | "videos" => self.videos.as_str(),
            "public" => self.public.as_str(),
            "applications" | "programs" => self.programs.as_str(),
            _ => return None,
        };
        (!path.is_empty()).then_some(path)
    }
}

/// Where an installed Windows application entry was discovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AppSource {
    RunningProcess,
    RegistryAppPath,
    StartMenuShortcut,
    ProgramFiles,
    LocalAppDataPrograms,
}

/// One discovered Windows application candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    /// Canonical executable (or shortcut target) path.
    pub path: String,
    /// Executable file stem without `.exe` (e.g. `"notepad"`, `"Code"`).
    pub exe_stem: String,
    /// Localized or Start Menu `.lnk` display name (e.g. `"Visual Studio Code"`, `"Bloc-notes"`).
    pub display_name: Option<String>,
    /// Optional AppUserModelID / package identifier.
    pub app_id: Option<String>,
    /// Optional Registry `App Paths` subkey name (e.g. `"chrome.exe"` or `"excel"`).
    pub reg_key: Option<String>,
    pub source: AppSource,
}

/// How an application candidate matched a query (`Identity` ALWAYS outranks `DisplayName`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchRank {
    /// Exact match on filename, exe stem, Registry `App Paths` key, or AppUserModelID.
    Identity,
    /// Exact match on localized / Start Menu `.lnk` display name.
    DisplayName,
}

/// Private-mode bound target specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundTarget {
    /// Bound app name (as supplied to `--private` / `target_app`).
    pub name: String,
    /// Canonical executable path of the bound target process.
    pub exe_path: String,
    /// Optional AppUserModelID / package identifier.
    pub app_id: Option<String>,
    /// True ONLY when this bound app is registered for BOTH `http` AND `https` URL associations.
    pub is_registered_browser: bool,
}

/// Window presentation mode when launching a target on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShowWindow {
    /// Background mode (`SW_SHOWNOACTIVATE = 4`): launch without stealing focus.
    NoActivate,
    /// Drive mode (`SW_SHOWNORMAL = 1`): bring window forward.
    Normal,
}

impl ShowWindow {
    pub fn win32_sw(self) -> i32 {
        match self {
            ShowWindow::NoActivate => 4, // SW_SHOWNOACTIVATE
            ShowWindow::Normal => 1,     // SW_SHOWNORMAL
        }
    }
}

/// What the executor should do after resolving and checking policy for `open`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenPlan {
    /// Dry-run: target resolved and policy passed; do NOT launch anything.
    DryRun { target: OpenTarget, kind: &'static str },
    /// Background or Drive: launch target with the specified focus behavior.
    Launch {
        target: OpenTarget,
        kind: &'static str,
        show: ShowWindow,
    },
}

/// True when `tld` (case-insensitive) is in the IANA ASCII root zone.
pub fn is_real_tld(tld: &str) -> bool {
    let low = tld.to_ascii_lowercase();
    IANA_TLDS.binary_search(&low.as_str()).is_ok()
}

/// True for local Windows drive paths like `C:\Users` or `D:/Work` (NOT URI schemes).
pub fn is_windows_drive_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')
}

/// True for UNC network paths (`\\server\share` or `//server/share`), which are refused.
pub fn is_unc_path(s: &str) -> bool {
    s.starts_with(r"\\") || s.starts_with("//")
}

/// Extracts an explicit RFC 3986 scheme prefix (`^[a-zA-Z][a-zA-Z0-9+.-]*:`), ignoring Windows drive paths.
pub fn explicit_scheme(text: &str) -> Option<&str> {
    if is_windows_drive_path(text) {
        return None;
    }
    let colon = text.find(':')?;
    let scheme = &text[..colon];
    let mut bytes = scheme.bytes();
    let first = bytes.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        Some(scheme)
    } else {
        None
    }
}

fn is_valid_domain_label(label: &str) -> bool {
    let b = label.as_bytes();
    if b.is_empty() || b.len() > 63 {
        return false;
    }
    if !b[0].is_ascii_alphanumeric() || !b[b.len() - 1].is_ascii_alphanumeric() {
        return false;
    }
    b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
}

fn is_valid_bare_domain(domain: &str) -> bool {
    let parts: Vec<&str> = domain.split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    let tld = parts[parts.len() - 1];
    if !(2..=63).contains(&tld.len()) || !tld.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    parts[..parts.len() - 1].iter().all(|p| is_valid_domain_label(p))
}

/// Promote a bare domain name with a real IANA TLD to `https://...`, or keep an
/// explicit scheme intact (so refused schemes are caught by `link_url` and NEVER
/// fall through to app lookup). Matches `src/freefall/open_links.py:instant_link`.
pub fn instant_link(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_whitespace) {
        return None;
    }
    if is_windows_drive_path(name) || is_unc_path(name) || name.starts_with('/') || name.starts_with('~') {
        return None;
    }
    let host_end = name.find(['/', '#', '?']).unwrap_or(name.len());
    let host = &name[..host_end];
    let (domain, port) = match host.split_once(':') {
        Some((d, p)) => (d, Some(p)),
        None => (host, None),
    };
    let low = domain.to_ascii_lowercase();
    let dot_count = low.bytes().filter(|&b| b == b'.').count();
    let local_bundle =
        (low.starts_with("com.") || low.starts_with("org.") || low.starts_with("net.") || low.starts_with("io."))
            && dot_count >= 2;
    let local_ext = [".app", ".exe", ".txt", ".md", ".pdf", ".docx", ".xlsx"]
        .iter()
        .any(|ext| low.ends_with(ext));
    let tld = low.rsplit('.').next().unwrap_or("");
    let port_ok = match port {
        None => true,
        Some(p) => !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()),
    };
    if !local_bundle && !local_ext && is_real_tld(tld) && is_valid_bare_domain(domain) && port_ok {
        return Some(format!("https://{name}"));
    }
    if explicit_scheme(name).is_some() {
        return Some(name.to_string());
    }
    None
}

/// Normalize a spoken or dictated open request (e.g. `"Open Amazon.com."` -> `"https://Amazon.com"`,
/// `"Open Notepad."` -> `"Notepad"`, `"Amazon.com."` -> `"https://Amazon.com"`, `"Notepad."` -> `"Notepad"`).
///
/// Refused schemes (`file:`, `javascript:`, `ms-msdt:`, etc.) are preserved verbatim so `link_url`
/// refuses them and they NEVER fall through to app lookup.
pub fn normalize_spoken_target(raw: &str) -> String {
    let mut s = raw.trim();
    // Strip optional polite / spoken "open " lead-in when called on a spoken phrase.
    let low = s.to_ascii_lowercase();
    for prefix in ["please open ", "open "] {
        if low.starts_with(prefix) {
            s = s[prefix.len()..].trim();
            break;
        }
    }
    // Unquote if wrapped in matching quotes ("..." or '...').
    let quoted =
        s.len() >= 2 && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')));
    if quoted {
        s = &s[1..s.len() - 1];
        if let Some(link) = instant_link(s) {
            return link;
        }
        return s.to_string();
    }
    // Check bare-domain promotion first; retry without one trailing full stop for dictated
    // sentences like "Open Amazon.com." or "example.org:8443." (matching instant.py:219-236).
    let mut link = instant_link(s);
    if s.ends_with('.')
        && !s.contains(['/', '#', '?'])
        && !link.as_deref().is_some_and(|l| l.starts_with("https://"))
        && let Some(retry) = instant_link(&s[..s.len() - 1])
        && retry.starts_with("https://")
    {
        link = Some(retry);
    }
    if let Some(l) = link {
        return l;
    }
    // Plain spoken app/folder name: strip a trailing sentence full stop ("Notepad." -> "Notepad")
    // without touching paths like "." or ".." or trailing slashes.
    if s.ends_with('.') && s != "." && s != ".." && !s.ends_with("\\.") && !s.ends_with("/.") {
        s = s.trim_end_matches('.');
    }
    s.trim().to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Validates percent-encoding (`%XX` strictly two hex digits) and decodes to bytes,
/// rejecting any control character in either raw or percent-decoded form.
fn validate_percent_and_printable(text: &str) -> Result<(), LinkError> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(LinkError::InvalidUrl);
            }
            let hi = hex_val(bytes[i + 1]).ok_or(LinkError::InvalidUrl)?;
            let lo = hex_val(bytes[i + 2]).ok_or(LinkError::InvalidUrl)?;
            let val = (hi << 4) | lo;
            if val < 0x20 || val == 0x7F {
                return Err(LinkError::InvalidUrl);
            }
            decoded.push(val);
            i += 3;
        } else {
            if bytes[i] < 0x20 || bytes[i] == 0x7F {
                return Err(LinkError::InvalidUrl);
            }
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    if let Ok(s) = std::str::from_utf8(&decoded)
        && s.chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(LinkError::InvalidUrl);
    }
    Ok(())
}

fn valid_mailto_path(path: &str) -> bool {
    // Matches `^[^@/:,;?&%]+@[\w.-]+$`
    let Some((local, domain)) = path.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() {
        return false;
    }
    if local
        .chars()
        .any(|c| matches!(c, '@' | '/' | ':' | ',' | ';' | '?' | '&' | '%'))
    {
        return false;
    }
    if !domain
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return false;
    }
    true
}

fn valid_http_authority(authority: &str) -> bool {
    if authority.is_empty() || authority.contains('@') || authority.contains('%') {
        return false;
    }
    let (host, port_opt, is_ipv6) = if let Some(rest) = authority.strip_prefix('[') {
        let Some((ipv6, after)) = rest.split_once(']') else {
            return false;
        };
        if ipv6.is_empty() || !ipv6.bytes().all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.')) {
            return false;
        }
        if after.is_empty() {
            (ipv6, None, true)
        } else if let Some(port) = after.strip_prefix(':') {
            (ipv6, Some(port), true)
        } else {
            return false;
        }
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h, Some(p), false)
    } else {
        (authority, None, false)
    };
    if host.is_empty() {
        return false;
    }
    if !is_ipv6
        && (host.contains(':')
            || host.bytes().all(|b| b == b'.')
            || host.starts_with('.')
            || host.contains("..")
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')))
    {
        return false;
    }
    if let Some(p) = port_opt {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let Ok(port_num) = p.parse::<u16>() else {
            return false;
        };
        if port_num == 0 {
            return false;
        }
    }
    true
}

/// Strictly validate an explicit `http`, `https`, or `mailto` URL.
///
/// - Returns `Ok(None)` when `name` has no explicit URI scheme (including Windows drive paths).
/// - Returns `Err(LinkError::SchemeRefused)` for any scheme other than `http`, `https`, `mailto`
///   (`file:`, `javascript:`, `ms-msdt:`, `cmd:`, `powershell:`, `ftp:`, etc.). A refused scheme
///   NEVER falls through to app lookup.
/// - Returns `Err(LinkError::InvalidUrl)` if > 200 chars, contains whitespace/`\`/`"`/`<`/`>`,
///   malformed `%XX`, control characters (raw or decoded), `user:pass@` credentials, invalid host/port,
///   or `mailto:` with `//`, `#`, invalid address, or query parameters other than `subject` and `body`.
pub fn link_url(name: &str) -> Result<Option<String>, LinkError> {
    let text = name.trim();
    let Some(raw_scheme) = explicit_scheme(text) else {
        return Ok(None);
    };
    let scheme = raw_scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "mailto") {
        return Err(LinkError::SchemeRefused);
    }
    if text.chars().count() > MAX_OPEN_CHARS {
        return Err(LinkError::InvalidUrl);
    }
    if text
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '"' | '<' | '>'))
    {
        return Err(LinkError::InvalidUrl);
    }
    validate_percent_and_printable(text)?;

    let after_colon = &text[raw_scheme.len() + 1..];
    if scheme == "mailto" {
        if after_colon.starts_with("//") || after_colon.contains('#') {
            return Err(LinkError::InvalidUrl);
        }
        let (path, query) = match after_colon.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (after_colon, None),
        };
        if !valid_mailto_path(path) {
            return Err(LinkError::InvalidUrl);
        }
        if let Some(q) = query {
            if q.is_empty() {
                return Err(LinkError::InvalidUrl);
            }
            for item in q.split('&') {
                let Some((key, _val)) = item.split_once('=') else {
                    return Err(LinkError::InvalidUrl);
                };
                if !matches!(key.to_ascii_lowercase().as_str(), "subject" | "body") {
                    return Err(LinkError::InvalidUrl);
                }
            }
        }
        return Ok(Some(text.to_string()));
    }

    // http / https
    let Some(rest) = after_colon.strip_prefix("//") else {
        return Err(LinkError::InvalidUrl);
    };
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    if !valid_http_authority(authority) {
        return Err(LinkError::InvalidUrl);
    }
    Ok(Some(text.to_string()))
}

/// Quote a single argument according to Windows `CommandLineToArgvW` rules
/// (doubles any run of backslashes immediately before `"` or the closing quote,
/// so root drive paths like `C:\` never escape their closing quote).
pub fn quote_win32_arg(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..backslashes * 2 + 1 {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..backslashes * 2 {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Extract the executable path from a Windows command line (quoted or unquoted),
/// preserving spaces in unquoted paths up to the `.exe` boundary (e.g.
/// `C:\Program Files\Mozilla Firefox\firefox.exe` or
/// `C:\Program Files (x86)\App\app.exe -- "%1"`).
pub fn extract_command_exe(cmd: &str) -> Option<String> {
    let s = cmd.trim();
    if s.is_empty() {
        return None;
    }
    let exe = if let Some(rest) = s.strip_prefix('"') {
        let end = rest.find('"')?;
        &rest[..end]
    } else {
        // `to_ascii_lowercase` preserves UTF-8 byte lengths 1:1.
        let lower = s.to_ascii_lowercase();
        let mut found_end = None;
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(".exe") {
            let end = search_from + rel + 4;
            let at_boundary = s[end..].is_empty() || s.as_bytes()[end].is_ascii_whitespace();
            if at_boundary {
                found_end = Some(end);
                break;
            }
            search_from = end;
        }
        match found_end {
            Some(end) => s[..end].trim(),
            None => s.split_whitespace().next()?,
        }
    };
    let exe = exe.trim();
    (!exe.is_empty()).then(|| normalize_folder_path(exe))
}

/// Normalize a local path (resolving `.` and `..`, preserving Windows drive prefix or leading `/`).
pub fn normalize_folder_path(raw: &str) -> String {
    let win = is_windows_drive_path(raw) || raw.contains('\\');
    let sep = if win { '\\' } else { '/' };
    let (prefix, tail) = if raw.len() >= 2 && raw.as_bytes()[0].is_ascii_alphabetic() && raw.as_bytes()[1] == b':' {
        (
            Some(format!("{}:", raw.as_bytes()[0].to_ascii_uppercase() as char)),
            &raw[2..],
        )
    } else {
        (None, raw)
    };
    let rooted = tail.starts_with(['\\', '/']);
    let mut parts: Vec<&str> = Vec::new();
    for seg in tail.split(['\\', '/']) {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let mut out = String::new();
    if let Some(p) = prefix {
        out.push_str(&p);
    }
    if rooted {
        out.push(sep);
    }
    out.push_str(&parts.join(&sep.to_string()));
    if out.is_empty() && rooted {
        out.push(sep);
    }
    out
}

/// Extract the target executable path from a Windows Shell Link (`.lnk`, MS-SHLLINK) binary file.
///
/// Pure OS-neutral parser: reads `LinkInfo` (`LocalBasePathUnicode` / `LocalBasePath` +
/// `CommonPathSuffix`) and falls back to `EnvironmentVariableDataBlock` (`0xA0000001`).
/// Returns `Some(path)` only for `.exe` targets (never scripts/URLs).
pub fn parse_lnk_target(bytes: &[u8]) -> Option<String> {
    const HEADER_SIZE: usize = 76;
    const LNK_CLSID: [u8; 16] = [
        0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
    ];
    if bytes.len() < HEADER_SIZE {
        return None;
    }
    let hdr_size = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    if hdr_size != HEADER_SIZE || bytes[4..20] != LNK_CLSID {
        return None;
    }
    let flags = u32::from_le_bytes(bytes[20..24].try_into().ok()?);
    let mut pos = HEADER_SIZE;

    // Bit 0: HasLinkTargetIDList
    if flags & 0x01 != 0 {
        if pos + 2 > bytes.len() {
            return None;
        }
        let id_list_len = u16::from_le_bytes(bytes[pos..pos + 2].try_into().ok()?) as usize;
        pos = pos.checked_add(2)?.checked_add(id_list_len)?;
        if pos > bytes.len() {
            return None;
        }
    }

    // Bit 1: HasLinkInfo
    if flags & 0x02 != 0 {
        if pos.checked_add(28).is_none_or(|end| end > bytes.len()) {
            return None;
        }
        let info_size = u32::from_le_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
        if info_size < 28 {
            return None;
        }
        let info_hdr_size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        let info_flags = u32::from_le_bytes(bytes[pos + 8..pos + 12].try_into().ok()?);
        let local_base_off = u32::from_le_bytes(bytes[pos + 16..pos + 20].try_into().ok()?) as usize;
        let suffix_off = u32::from_le_bytes(bytes[pos + 24..pos + 28].try_into().ok()?) as usize;
        let info_end = pos.checked_add(info_size)?;
        if info_end > bytes.len() {
            return None;
        }
        if info_flags & 0x01 != 0 {
            let info = &bytes[pos..info_end];
            let target = if info_hdr_size >= 0x24 && info.len() >= 36 {
                let uni_base = u32::from_le_bytes(info[28..32].try_into().ok()?) as usize;
                let uni_suf = u32::from_le_bytes(info[32..36].try_into().ok()?) as usize;
                if uni_base != 0 {
                    let base = read_utf16z(info, uni_base)?;
                    let suf = if uni_suf != 0 {
                        read_utf16z(info, uni_suf).unwrap_or_default()
                    } else {
                        String::new()
                    };
                    Some(format!("{base}{suf}"))
                } else {
                    None
                }
            } else {
                None
            }
            .or_else(|| {
                let base = read_cstr(info, local_base_off)?;
                let suf = read_cstr(info, suffix_off).unwrap_or_default();
                Some(format!("{base}{suf}"))
            });
            if let Some(p) = target
                && p.to_ascii_lowercase().ends_with(".exe")
            {
                return Some(p);
            }
        }
        pos = info_end;
    }

    // Skip StringData blocks (bits 2..6: NAME, RELATIVE_PATH, WORKING_DIR, ARGUMENTS, ICON_LOCATION)
    let is_unicode = flags & 0x80 != 0;
    for bit in [0x04u32, 0x08, 0x10, 0x20, 0x40] {
        if flags & bit != 0 {
            if pos.checked_add(2).is_none_or(|end| end > bytes.len()) {
                return None;
            }
            let count = u16::from_le_bytes(bytes[pos..pos + 2].try_into().ok()?) as usize;
            let char_bytes = if is_unicode { count.checked_mul(2)? } else { count };
            pos = pos.checked_add(2)?.checked_add(char_bytes)?;
            if pos > bytes.len() {
                return None;
            }
        }
    }

    // ExtraData blocks: look for EnvironmentVariableDataBlock (signature 0xA0000001).
    while pos.checked_add(4).is_some_and(|end| end <= bytes.len()) {
        let block_size = u32::from_le_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
        let Some(next_pos) = pos.checked_add(block_size) else {
            break;
        };
        if block_size < 4 || next_pos > bytes.len() {
            break;
        }
        if block_size >= 788 {
            let sig = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?);
            if sig == 0xA000_0001 {
                let block = &bytes[pos..next_pos];
                if let Some(p) = read_utf16z(block, 268).or_else(|| read_cstr(block, 8))
                    && p.to_ascii_lowercase().ends_with(".exe")
                {
                    return Some(p);
                }
            }
        }
        pos = next_pos;
    }
    None
}

fn read_cstr(buf: &[u8], offset: usize) -> Option<String> {
    if offset >= buf.len() {
        return None;
    }
    let slice = &buf[offset..];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    Some(String::from_utf8_lossy(&slice[..end]).into_owned())
}

fn read_utf16z(buf: &[u8], offset: usize) -> Option<String> {
    if offset + 2 > buf.len() {
        return None;
    }
    let mut units = Vec::new();
    let mut i = offset;
    while i + 2 <= buf.len() {
        let u = u16::from_le_bytes([buf[i], buf[i + 1]]);
        if u == 0 {
            break;
        }
        units.push(u);
        i += 2;
    }
    (!units.is_empty()).then(|| String::from_utf16_lossy(&units))
}

fn canonical_path_key(path: &str) -> String {
    normalize_folder_path(path).to_ascii_lowercase()
}

fn strip_exe(s: &str) -> &str {
    s.strip_suffix(".exe")
        .or_else(|| s.strip_suffix(".EXE"))
        .or_else(|| {
            let low = s.to_ascii_lowercase();
            low.ends_with(".exe").then(|| &s[..s.len() - 4])
        })
        .unwrap_or(s)
}

fn file_name_of(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Classify how `entry` matches `query`. Exact filename/exe/reg_key/app_id is `Identity`;
/// localized or Start Menu shortcut display name is `DisplayName`.
pub fn match_app_entry(query: &str, entry: &AppEntry) -> Option<MatchRank> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    let q_stem = strip_exe(q);
    let fname = file_name_of(&entry.path);
    let fstem = strip_exe(fname);
    if q.eq_ignore_ascii_case(fname)
        || q.eq_ignore_ascii_case(&entry.exe_stem)
        || q_stem.eq_ignore_ascii_case(&entry.exe_stem)
        || q_stem.eq_ignore_ascii_case(fstem)
    {
        return Some(MatchRank::Identity);
    }
    if let Some(rk) = &entry.reg_key
        && (q.eq_ignore_ascii_case(rk) || q_stem.eq_ignore_ascii_case(strip_exe(rk)))
    {
        return Some(MatchRank::Identity);
    }
    if let Some(id) = &entry.app_id
        && q.eq_ignore_ascii_case(id)
    {
        return Some(MatchRank::Identity);
    }
    if let Some(disp) = &entry.display_name
        && q.eq_ignore_ascii_case(disp.trim())
    {
        return Some(MatchRank::DisplayName);
    }
    None
}

/// Resolve an application query against discovered Windows apps across running processes,
/// Registry `App Paths`, Start Menu `.lnk` shortcuts, `%ProgramFiles%`, `%ProgramFiles(x86)%`,
/// and `%LOCALAPPDATA%\Programs`.
///
/// Rules (1:1 with `ApplicationNames.swift`):
/// - Exact exe/filename/App Paths key/AppUserModelID (`Identity`) ALWAYS outranks localized/display name.
/// - Duplicate records pointing to the same canonical executable path collapse into one candidate.
/// - Ambiguous matches (>= 2 distinct executables at the deciding rank) are REFUSED!
pub fn resolve_app(query: &str, catalog: &[AppEntry]) -> Result<OpenTarget, OpenError> {
    let q = query.trim();
    if q.is_empty() || q.contains(['\0', '/', '\\']) || q.starts_with('~') {
        return Err(OpenError::NotFound);
    }
    // Key by canonical normalized path so multiple discovery sources pointing to the same exe deduplicate.
    let mut identity_hits: BTreeMap<String, &AppEntry> = BTreeMap::new();
    let mut display_hits: BTreeMap<String, &AppEntry> = BTreeMap::new();

    for entry in catalog {
        let Some(rank) = match_app_entry(q, entry) else {
            continue;
        };
        let key = canonical_path_key(&entry.path);
        match rank {
            MatchRank::Identity => {
                identity_hits
                    .entry(key)
                    .and_modify(|cur| {
                        if entry.source < cur.source || (cur.display_name.is_none() && entry.display_name.is_some()) {
                            *cur = entry;
                        }
                    })
                    .or_insert(entry);
            }
            MatchRank::DisplayName => {
                display_hits
                    .entry(key)
                    .and_modify(|cur| {
                        if entry.source < cur.source {
                            *cur = entry;
                        }
                    })
                    .or_insert(entry);
            }
        }
    }

    let deciding = if !identity_hits.is_empty() {
        identity_hits
    } else {
        display_hits
    };
    match deciding.len() {
        0 => Err(OpenError::NotFound),
        1 => {
            let entry = deciding.values().next().unwrap();
            Ok(OpenTarget::App {
                path: entry.path.clone(),
                display_name: entry.display_name.clone(),
            })
        }
        _ => Err(OpenError::Ambiguous {
            matches: deciding.values().map(|e| e.path.clone()).collect(),
        }),
    }
}

/// Resolve an `open` target string into a link, plain folder, or Windows application.
///
/// Precedence:
/// 1. Spoken normalization + bare-domain `https://` promotion (e.g. `"Open Amazon.com."` -> `https://Amazon.com`).
/// 2. Strict `http`/`https`/`mailto` validation (refused schemes NEVER fall through!).
/// 3. Explicit absolute/tilde folder path (`is_plain_folder` only; never arbitrary files/executables or UNC).
/// 4. Windows known folders (`Home`, `Desktop`, `Documents`, `Downloads`, `Pictures`, `Music`, `Videos`, etc.).
/// 5. Installed & running Windows application discovery (exact exe > display name; ambiguous refused).
pub fn resolve(
    raw: &str,
    known: &KnownFolders,
    is_plain_folder: &dyn Fn(&str) -> bool,
    catalog: &[AppEntry],
) -> Result<OpenTarget, OpenError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(OpenError::NotFound);
    }
    let normalized = normalize_spoken_target(trimmed);
    if normalized.is_empty() || normalized.contains('\0') {
        return Err(OpenError::NotFound);
    }

    // 1-2. Links and refused schemes (NEVER fall through on scheme refusal or invalid URL).
    if let Some(url) = link_url(&normalized).map_err(OpenError::Link)? {
        return Ok(OpenTarget::Link { url, browser: None });
    }

    // Refuse UNC paths so opening never initiates outbound SMB/NTLM auth.
    if is_unc_path(&normalized) {
        return Err(OpenError::NotFound);
    }

    // 3. Explicit tilde or absolute folder path (plain directory ONLY, never a file/exe).
    let is_tilde = normalized == "~" || normalized.starts_with("~/") || normalized.starts_with("~\\");
    if is_tilde || is_windows_drive_path(&normalized) || normalized.starts_with('/') {
        let expanded = if is_tilde {
            if known.home.is_empty() {
                return Err(OpenError::NotFound);
            }
            let tail = &normalized[1..];
            format!("{}{}", known.home.trim_end_matches(['\\', '/']), tail)
        } else {
            normalized.clone()
        };
        let path = normalize_folder_path(&expanded);
        return if is_plain_folder(&path) {
            Ok(OpenTarget::Folder { path })
        } else {
            Err(OpenError::NotFound)
        };
    }

    // 4. Spoken Windows known folders.
    if let Some(folder_path) = known.lookup(&normalized) {
        let path = normalize_folder_path(folder_path);
        if is_plain_folder(&path) {
            return Ok(OpenTarget::Folder { path });
        }
    }

    // 5. Installed and running Windows applications.
    resolve_app(&normalized, catalog)
}

/// True when `app_path` refers to the bound Private-mode target application.
/// When `bound.exe_path` is known, requires an exact canonical path match so a
/// different binary sharing the same filename (e.g. `C:\Temp\notepad.exe`) cannot
/// spoof the bound executable. Falls back to `bound.name` stem matching only when
/// `bound.exe_path` is empty.
pub fn is_bound_target_app(app_path: &str, bound: &BoundTarget) -> bool {
    if !bound.exe_path.trim().is_empty() {
        return canonical_path_key(app_path) == canonical_path_key(&bound.exe_path);
    }
    let candidate_stem = strip_exe(file_name_of(app_path));
    let bound_name_stem = strip_exe(file_name_of(&bound.name));
    !candidate_stem.is_empty() && candidate_stem.eq_ignore_ascii_case(bound_name_stem)
}

/// Resolve and apply mode & Private-mode policy to an `open` target.
///
/// - `Guide`: always refused (`guide_mode`).
/// - Private mode (`bound.is_some()`):
///   - Refuses `mailto:` drafts (`off_target_app`).
///   - Refuses all folders (`off_target_app`).
///   - Refuses any app other than the bound target (`off_target_app`).
///   - Allows `http`/`https` ONLY if the bound target is a registered browser for BOTH `http` and `https`,
///     pinning `browser = Some(bound.exe_path)`.
/// - `DryRun`: validates resolution & policy only; returns `OpenPlan::DryRun` (launches nothing).
/// - `Background`: returns `OpenPlan::Launch { show: ShowWindow::NoActivate }` (`SW_SHOWNOACTIVATE`).
/// - `Drive`: returns `OpenPlan::Launch { show: ShowWindow::Normal }` (`SW_SHOWNORMAL`).
pub fn plan_open(
    raw: &str,
    mode: Mode,
    bound: Option<&BoundTarget>,
    known: &KnownFolders,
    is_plain_folder: &dyn Fn(&str) -> bool,
    catalog: &[AppEntry],
) -> Result<OpenPlan, OpenError> {
    if mode == Mode::Guide {
        return Err(OpenError::GuideMode);
    }
    let mut target = resolve(raw, known, is_plain_folder, catalog)?;
    if let Some(bound) = bound {
        match &mut target {
            OpenTarget::Link { url, browser } => {
                if url.to_ascii_lowercase().starts_with("mailto:") {
                    return Err(OpenError::OffTargetApp);
                }
                if !bound.is_registered_browser || bound.exe_path.is_empty() {
                    return Err(OpenError::OffTargetApp);
                }
                *browser = Some(bound.exe_path.clone());
            }
            OpenTarget::App { path, .. } => {
                if !is_bound_target_app(path, bound) {
                    return Err(OpenError::OffTargetApp);
                }
            }
            OpenTarget::Folder { .. } => {
                return Err(OpenError::OffTargetApp);
            }
        }
    }
    let kind = target.kind();
    match mode {
        Mode::Guide => Err(OpenError::GuideMode),
        Mode::DryRun => Ok(OpenPlan::DryRun { target, kind }),
        Mode::Background => Ok(OpenPlan::Launch {
            target,
            kind,
            show: ShowWindow::NoActivate,
        }),
        Mode::Drive => Ok(OpenPlan::Launch {
            target,
            kind,
            show: ShowWindow::Normal,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_folders() -> KnownFolders {
        KnownFolders::from_profile(r"C:\Users\runneradmin", r"C:\Program Files", r"C:\Public")
    }

    fn test_catalog() -> Vec<AppEntry> {
        vec![
            AppEntry {
                path: r"C:\Windows\System32\notepad.exe".into(),
                exe_stem: "notepad".into(),
                display_name: Some("Notepad".into()),
                app_id: None,
                reg_key: Some("notepad.exe".into()),
                source: AppSource::RunningProcess,
            },
            AppEntry {
                path: r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
                exe_stem: "chrome".into(),
                display_name: Some("Google Chrome".into()),
                app_id: Some("Chrome".into()),
                reg_key: Some("chrome.exe".into()),
                source: AppSource::RegistryAppPath,
            },
            AppEntry {
                path: r"C:\Program Files\Microsoft VS Code\Code.exe".into(),
                exe_stem: "Code".into(),
                display_name: Some("Visual Studio Code".into()),
                app_id: None,
                reg_key: None,
                source: AppSource::StartMenuShortcut,
            },
        ]
    }

    #[test]
    fn tlds_array_is_strictly_sorted_for_binary_search() {
        for pair in IANA_TLDS.windows(2) {
            assert!(pair[0] < pair[1], "unsorted TLD pair: {} >= {}", pair[0], pair[1]);
        }
        assert!(is_real_tld("com"));
        assert!(is_real_tld("COM"));
        assert!(is_real_tld("org"));
        assert!(!is_real_tld("csv"));
        assert!(!is_real_tld("exe"));
    }

    #[test]
    fn strict_url_and_mailto_validation_never_falls_through_on_bad_scheme() {
        assert_eq!(
            link_url("https://example.com/path?a=1").unwrap().as_deref(),
            Some("https://example.com/path?a=1")
        );
        assert_eq!(
            link_url("http://localhost:8080/test").unwrap().as_deref(),
            Some("http://localhost:8080/test")
        );
        assert_eq!(
            link_url("mailto:alice@example.com?subject=Hello&body=World%201")
                .unwrap()
                .as_deref(),
            Some("mailto:alice@example.com?subject=Hello&body=World%201")
        );

        // Refused schemes NEVER fall through.
        for bad_scheme in [
            "file:///C:/Windows/notepad.exe",
            "javascript:alert(1)",
            "ms-msdt:/id",
            "cmd:calc",
            "powershell:whoami",
            "ftp://example.com/file",
            "tel:+15551234",
        ] {
            assert_eq!(link_url(bad_scheme), Err(LinkError::SchemeRefused), "{bad_scheme}");
            let err = resolve(bad_scheme, &test_folders(), &|_| true, &test_catalog()).unwrap_err();
            assert_eq!(err, OpenError::Link(LinkError::SchemeRefused), "{bad_scheme}");
            assert_eq!(err.wire_error(), "open_scheme_refused");
        }

        // Invalid URLs / mailto injections.
        let long_url = format!("https://example.com/{}", "a".repeat(190));
        for bad_url in [
            long_url.as_str(),
            "https://example.com\\evil",
            "https://user:pass@example.com",
            "https://user@example.com",
            "https://example.com/%0a",
            "https://example.com/%ZZ",
            "https://example.com:0/x",
            "https://example.com:/x",
            "https://example.com/has space",
            "mailto://alice@example.com",
            "mailto:alice@example.com#frag",
            "mailto:alice@example.com?cc=bob@example.com",
            "mailto:alice@example.com?attachment=C:/secret",
            "mailto:alice@example.com?subject",
            "mailto:not-an-email",
        ] {
            assert_eq!(link_url(bad_url), Err(LinkError::InvalidUrl), "{bad_url}");
        }
    }

    #[test]
    fn bare_domain_promotion_and_spoken_trailing_period_stripping() {
        let folders = test_folders();
        let catalog = test_catalog();
        assert_eq!(
            resolve("Open Amazon.com.", &folders, &|_| false, &catalog).unwrap(),
            OpenTarget::Link {
                url: "https://Amazon.com".into(),
                browser: None
            }
        );
        assert_eq!(
            resolve("Amazon.com.", &folders, &|_| false, &catalog).unwrap(),
            OpenTarget::Link {
                url: "https://Amazon.com".into(),
                browser: None
            }
        );
        assert_eq!(
            resolve("example.org:8443.", &folders, &|_| false, &catalog).unwrap(),
            OpenTarget::Link {
                url: "https://example.org:8443".into(),
                browser: None
            }
        );
        assert_eq!(
            resolve("Open Notepad.", &folders, &|_| false, &catalog).unwrap(),
            OpenTarget::App {
                path: r"C:\Windows\System32\notepad.exe".into(),
                display_name: Some("Notepad".into()),
            }
        );
        // Local file extensions & bundle IDs are NOT promoted to https://.
        assert_eq!(instant_link("budget.csv"), None);
        assert_eq!(instant_link("notepad.exe"), None);
        assert_eq!(instant_link("Notes.app"), None);
        assert_eq!(instant_link("com.microsoft.VSCode"), None);
    }

    #[test]
    fn known_folders_and_plain_folder_paths_refuse_files_and_unc() {
        let folders = test_folders();
        let existing_dirs = [
            r"C:\Users\runneradmin",
            r"C:\Users\runneradmin\Desktop",
            r"C:\Users\runneradmin\Documents",
            r"C:\Users\runneradmin\Downloads",
            r"C:\Users\runneradmin\Pictures",
            r"C:\Users\runneradmin\Music",
            r"C:\Users\runneradmin\Videos",
            r"C:\Public",
            r"C:\Program Files",
        ];
        let is_dir = |p: &str| existing_dirs.iter().any(|d| d.eq_ignore_ascii_case(p));
        for (query, want) in [
            ("Home", r"C:\Users\runneradmin"),
            ("home folder", r"C:\Users\runneradmin"),
            ("Desktop", r"C:\Users\runneradmin\Desktop"),
            ("Documents.", r"C:\Users\runneradmin\Documents"),
            ("Downloads", r"C:\Users\runneradmin\Downloads"),
            ("Pictures", r"C:\Users\runneradmin\Pictures"),
            ("Music", r"C:\Users\runneradmin\Music"),
            ("Videos", r"C:\Users\runneradmin\Videos"),
            ("Movies", r"C:\Users\runneradmin\Videos"),
            ("~", r"C:\Users\runneradmin"),
            ("~/Downloads", r"C:\Users\runneradmin\Downloads"),
            (r"~\Desktop", r"C:\Users\runneradmin\Desktop"),
            (r"C:\Users\runneradmin\Documents", r"C:\Users\runneradmin\Documents"),
        ] {
            assert_eq!(
                resolve(query, &folders, &is_dir, &[]).unwrap(),
                OpenTarget::Folder { path: want.into() },
                "{query}"
            );
        }
        // Arbitrary executables/files and UNC shares are refused.
        assert_eq!(
            resolve(r"C:\Windows\System32\notepad.exe", &folders, &is_dir, &[]),
            Err(OpenError::NotFound)
        );
        assert_eq!(
            resolve(r"\\fileserver\share", &folders, &|_| true, &[]),
            Err(OpenError::NotFound)
        );
    }

    #[test]
    fn identity_outranks_display_name_and_ambiguous_matches_are_refused() {
        let catalog = vec![
            AppEntry {
                path: r"C:\Program Files\Alpha\notes.exe".into(),
                exe_stem: "notes".into(),
                display_name: Some("Alpha Notes".into()),
                app_id: None,
                reg_key: None,
                source: AppSource::ProgramFiles,
            },
            AppEntry {
                path: r"C:\Program Files\Beta\beta.exe".into(),
                exe_stem: "beta".into(),
                display_name: Some("Notes".into()),
                app_id: None,
                reg_key: None,
                source: AppSource::StartMenuShortcut,
            },
        ];
        // Exact exe stem "notes" outranks localized display name "Notes".
        assert_eq!(
            resolve_app("Notes", &catalog).unwrap(),
            OpenTarget::App {
                path: r"C:\Program Files\Alpha\notes.exe".into(),
                display_name: Some("Alpha Notes".into()),
            }
        );

        // Two distinct apps with the same display name and no identity match -> REFUSED!
        let ambiguous = vec![
            AppEntry {
                path: r"C:\Program Files\ToolA\a.exe".into(),
                exe_stem: "a".into(),
                display_name: Some("My Tool".into()),
                app_id: None,
                reg_key: None,
                source: AppSource::StartMenuShortcut,
            },
            AppEntry {
                path: r"C:\Program Files\ToolB\b.exe".into(),
                exe_stem: "b".into(),
                display_name: Some("My Tool".into()),
                app_id: None,
                reg_key: None,
                source: AppSource::LocalAppDataPrograms,
            },
        ];
        assert!(matches!(
            resolve_app("My Tool", &ambiguous),
            Err(OpenError::Ambiguous { .. })
        ));

        // Same canonical path from two sources (Start Menu .lnk + Program Files) collapses to one hit!
        let dedup = vec![
            AppEntry {
                path: r"C:\Program Files\ToolA\a.exe".into(),
                exe_stem: "a".into(),
                display_name: Some("My Tool".into()),
                app_id: None,
                reg_key: None,
                source: AppSource::StartMenuShortcut,
            },
            AppEntry {
                path: r"c:\program files\toola\a.exe".into(),
                exe_stem: "a".into(),
                display_name: Some("My Tool".into()),
                app_id: None,
                reg_key: None,
                source: AppSource::ProgramFiles,
            },
        ];
        assert!(resolve_app("My Tool", &dedup).is_ok());
    }

    #[test]
    fn private_mode_and_mode_launch_policies_match_spec() {
        let folders = test_folders();
        let catalog = test_catalog();
        let notepad = BoundTarget {
            name: "Notepad".into(),
            exe_path: r"C:\Windows\System32\notepad.exe".into(),
            app_id: None,
            is_registered_browser: false,
        };
        let chrome = BoundTarget {
            name: "chrome".into(),
            exe_path: r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
            app_id: Some("Chrome".into()),
            is_registered_browser: true,
        };

        // Guide mode refuses everything.
        assert_eq!(
            plan_open("Notepad", Mode::Guide, None, &folders, &|_| false, &catalog),
            Err(OpenError::GuideMode)
        );

        // Private mode refuses mailto, folders, other apps, and web links on non-browsers.
        assert_eq!(
            plan_open(
                "mailto:alice@example.com",
                Mode::Drive,
                Some(&chrome),
                &folders,
                &|_| false,
                &catalog
            ),
            Err(OpenError::OffTargetApp)
        );
        assert_eq!(
            plan_open("Downloads", Mode::Drive, Some(&chrome), &folders, &|_| true, &catalog),
            Err(OpenError::OffTargetApp)
        );
        assert_eq!(
            plan_open("Notepad", Mode::Drive, Some(&chrome), &folders, &|_| false, &catalog),
            Err(OpenError::OffTargetApp)
        );
        assert_eq!(
            plan_open(
                "https://example.com",
                Mode::Drive,
                Some(&notepad),
                &folders,
                &|_| false,
                &catalog
            ),
            Err(OpenError::OffTargetApp)
        );

        // Private mode allows web links in bound browser and pins browser path.
        assert_eq!(
            plan_open(
                "https://example.com",
                Mode::Background,
                Some(&chrome),
                &folders,
                &|_| false,
                &catalog
            )
            .unwrap(),
            OpenPlan::Launch {
                target: OpenTarget::Link {
                    url: "https://example.com".into(),
                    browser: Some(chrome.exe_path.clone()),
                },
                kind: "url",
                show: ShowWindow::NoActivate,
            }
        );

        // Drive uses SW_SHOWNORMAL, Background uses SW_SHOWNOACTIVATE, DryRun does not launch.
        assert_eq!(
            plan_open("Notepad", Mode::Drive, Some(&notepad), &folders, &|_| false, &catalog).unwrap(),
            OpenPlan::Launch {
                target: OpenTarget::App {
                    path: notepad.exe_path.clone(),
                    display_name: Some("Notepad".into()),
                },
                kind: "app",
                show: ShowWindow::Normal,
            }
        );
        assert_eq!(
            plan_open("Notepad", Mode::DryRun, Some(&notepad), &folders, &|_| false, &catalog).unwrap(),
            OpenPlan::DryRun {
                target: OpenTarget::App {
                    path: notepad.exe_path,
                    display_name: Some("Notepad".into()),
                },
                kind: "app",
            }
        );
    }

    #[test]
    fn parses_ms_shllink_target_exe_and_rejects_non_exe() {
        fn build_lnk(target: &str) -> Vec<u8> {
            let mut buf = vec![0u8; 76];
            buf[0..4].copy_from_slice(&76u32.to_le_bytes());
            buf[4..20].copy_from_slice(&[
                0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
            ]);
            buf[20..24].copy_from_slice(&0x02u32.to_le_bytes()); // HasLinkInfo
            let base_off: u32 = 28;
            let mut info = vec![0u8; 28];
            info.extend_from_slice(target.as_bytes());
            info.push(0);
            let suf_off = info.len() as u32;
            info.push(0);
            let info_size = info.len() as u32;
            info[0..4].copy_from_slice(&info_size.to_le_bytes());
            info[4..8].copy_from_slice(&28u32.to_le_bytes());
            info[8..12].copy_from_slice(&1u32.to_le_bytes()); // VolumeIDAndLocalBasePath
            info[16..20].copy_from_slice(&base_off.to_le_bytes());
            info[24..28].copy_from_slice(&suf_off.to_le_bytes());
            buf.extend_from_slice(&info);
            buf
        }

        let lnk = build_lnk(r"C:\Program Files\Demo\demo.exe");
        assert_eq!(
            parse_lnk_target(&lnk).as_deref(),
            Some(r"C:\Program Files\Demo\demo.exe")
        );
        let script_lnk = build_lnk(r"C:\Tools\evil.bat");
        assert_eq!(parse_lnk_target(&script_lnk), None);
        assert_eq!(parse_lnk_target(b"not a lnk"), None);
    }
}
