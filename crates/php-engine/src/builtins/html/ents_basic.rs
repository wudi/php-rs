// generated from php-src ext/standard/html_tables/ents_basic.txt
pub static ENCODE: &[(u32, &str)] = &[
    (0x22, "quot"),
    (0x26, "amp"),
    (0x27, "#039"),
    (0x3C, "lt"),
    (0x3E, "gt"),
];
pub static DECODE: &[(&str, u32)] = &[
    ("#039", 0x27),
    ("amp", 0x26),
    ("gt", 0x3E),
    ("lt", 0x3C),
    ("quot", 0x22),
];
