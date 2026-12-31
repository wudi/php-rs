#[cfg(feature = "ext-intl")]
#[test]
fn calendar_weekend() {
    super::Case::new(
        "intl/calendar_weekend.php",
        r#"<?php
// requires: intl

function weekendSchedule(IntlCalendar $calendar): array
{
    $schedule = [];
    foreach (range(1, 7) as $day) {
        $schedule[] = [
            $calendar->getDayOfWeekType($day),
            $calendar->getWeekendTransition($day),
            $calendar->getErrorCode(),
        ];
    }
    return $schedule;
}

foreach (['en_US', 'ar_SA', 'fa', 'hi_IN', 'en-US-u-rg-afzzzz', 'en@sd=afx', 'und_YD'] as $locale) {
    $calendar = IntlCalendar::createInstance('America/Los_Angeles', $locale);
    $formatter = new IntlDateFormatter('en_US', 0, 0, null, $calendar);
    echo json_encode(weekendSchedule((clone $formatter)->getCalendarObject())), "\n";

    $calendar->setTime(0);
    var_dump($calendar->isWeekend(), $calendar->isWeekend(86_400_000), $calendar->getTime());
}

$formatter->setCalendar(IntlCalendar::createInstance('UTC', 'und_AF'));
echo json_encode(weekendSchedule($formatter->getCalendarObject())), "\n";
$formatter->setCalendar(IntlDateFormatter::GREGORIAN);
echo json_encode(weekendSchedule($formatter->getCalendarObject())), "\n";
"#,
    )
    .check(
        r#"[[1,86400000,0],[0,false,1],[0,false,1],[0,false,1],[0,false,1],[0,false,1],[1,0,0]]
bool(false)
bool(false)
float(0)
[[0,false,1],[0,false,1],[0,false,1],[0,false,1],[0,false,1],[1,0,0],[1,86400000,0]]
bool(false)
bool(false)
float(0)
[[0,false,1],[0,false,1],[0,false,1],[0,false,1],[0,false,1],[1,0,0],[0,false,1]]
bool(false)
bool(false)
float(0)
[[1,0,0],[0,false,1],[0,false,1],[0,false,1],[0,false,1],[0,false,1],[0,false,1]]
bool(false)
bool(false)
float(0)
[[0,false,1],[0,false,1],[0,false,1],[0,false,1],[1,0,0],[1,86400000,0],[0,false,1]]
bool(false)
bool(true)
float(0)
[[0,false,1],[0,false,1],[0,false,1],[0,false,1],[1,0,0],[1,86400000,0],[0,false,1]]
bool(false)
bool(true)
float(0)
[[1,86400000,0],[0,false,1],[0,false,1],[0,false,1],[0,false,1],[0,false,1],[1,0,0]]
bool(false)
bool(false)
float(0)
[[0,false,1],[0,false,1],[0,false,1],[0,false,1],[1,0,0],[1,86400000,0],[0,false,1]]
[[1,86400000,0],[0,false,1],[0,false,1],[0,false,1],[0,false,1],[0,false,1],[1,0,0]]
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn character_break_navigation() {
    super::Case::new("intl/character_break_navigation.php", r#"<?php
$b = IntlBreakIterator::createCharacterInstance("en");
foreach (["é\u{0301}👩‍👧a", "\u{094D}क", "a\xE2\x82b", str_repeat("éabc", 50)] as $text) {
    $b->setText($text);
    var_dump(iterator_to_array($b, false));
    foreach ([-1, 0, 1, 2, 4, 5, strlen($text), strlen($text) + 1] as $offset) {
        var_dump($b->following($offset), $b->preceding($offset),
                 $b->isBoundary($offset), $b->current());
    }
    $b->last();
    $b->first();
    var_dump($b->previous(), $b->next(), $b->current());
    $clone = clone $b;
    $b->setText("new");
    var_dump($clone->getText(), $clone->current(), $clone->next());
}
"#)
        .check(b"array(4) {\n  [0]=>\n  int(0)\n  [1]=>\n  int(4)\n  [2]=>\n  int(15)\n  [3]=>\n  int(16)\n}\nint(0)\nint(-1)\nbool(false)\nint(0)\nint(4)\nint(-1)\nbool(true)\nint(0)\nint(4)\nint(-1)\nbool(false)\nint(4)\nint(4)\nint(0)\nbool(false)\nint(4)\nint(15)\nint(0)\nbool(true)\nint(4)\nint(15)\nint(0)\nbool(false)\nint(15)\nint(-1)\nint(15)\nbool(true)\nint(16)\nint(-1)\nint(16)\nbool(false)\nint(16)\nint(-1)\nint(-1)\nint(4)\nstring(16) \"\xc3\xa9\xcc\x81\xf0\x9f\x91\xa9\xe2\x80\x8d\xf0\x9f\x91\xa7a\"\nint(4)\nint(15)\narray(2) {\n  [0]=>\n  int(0)\n  [1]=>\n  int(6)\n}\nint(0)\nint(-1)\nbool(false)\nint(0)\nint(6)\nint(-1)\nbool(true)\nint(0)\nint(6)\nint(-1)\nbool(false)\nint(6)\nint(6)\nint(-1)\nbool(false)\nint(6)\nint(6)\nint(0)\nbool(false)\nint(6)\nint(6)\nint(0)\nbool(false)\nint(6)\nint(-1)\nint(0)\nbool(true)\nint(6)\nint(-1)\nint(6)\nbool(false)\nint(6)\nint(-1)\nint(-1)\nint(6)\nstring(6) \"\xe0\xa5\x8d\xe0\xa4\x95\"\nint(6)\nint(-1)\narray(4) {\n  [0]=>\n  int(0)\n  [1]=>\n  int(1)\n  [2]=>\n  int(3)\n  [3]=>\n  int(4)\n}\nint(0)\nint(-1)\nbool(false)\nint(0)\nint(1)\nint(-1)\nbool(true)\nint(0)\nint(3)\nint(0)\nbool(true)\nint(1)\nint(3)\nint(0)\nbool(false)\nint(3)\nint(-1)\nint(3)\nbool(true)\nint(4)\nint(-1)\nint(4)\nbool(false)\nint(4)\nint(-1)\nint(3)\nbool(true)\nint(4)\nint(-1)\nint(4)\nbool(false)\nint(4)\nint(-1)\nint(-1)\nint(1)\nstring(4) \"a\xe2\x82b\"\nint(1)\nint(3)\narray(201) {\n  [0]=>\n  int(0)\n  [1]=>\n  int(2)\n  [2]=>\n  int(3)\n  [3]=>\n  int(4)\n  [4]=>\n  int(5)\n  [5]=>\n  int(7)\n  [6]=>\n  int(8)\n  [7]=>\n  int(9)\n  [8]=>\n  int(10)\n  [9]=>\n  int(12)\n  [10]=>\n  int(13)\n  [11]=>\n  int(14)\n  [12]=>\n  int(15)\n  [13]=>\n  int(17)\n  [14]=>\n  int(18)\n  [15]=>\n  int(19)\n  [16]=>\n  int(20)\n  [17]=>\n  int(22)\n  [18]=>\n  int(23)\n  [19]=>\n  int(24)\n  [20]=>\n  int(25)\n  [21]=>\n  int(27)\n  [22]=>\n  int(28)\n  [23]=>\n  int(29)\n  [24]=>\n  int(30)\n  [25]=>\n  int(32)\n  [26]=>\n  int(33)\n  [27]=>\n  int(34)\n  [28]=>\n  int(35)\n  [29]=>\n  int(37)\n  [30]=>\n  int(38)\n  [31]=>\n  int(39)\n  [32]=>\n  int(40)\n  [33]=>\n  int(42)\n  [34]=>\n  int(43)\n  [35]=>\n  int(44)\n  [36]=>\n  int(45)\n  [37]=>\n  int(47)\n  [38]=>\n  int(48)\n  [39]=>\n  int(49)\n  [40]=>\n  int(50)\n  [41]=>\n  int(52)\n  [42]=>\n  int(53)\n  [43]=>\n  int(54)\n  [44]=>\n  int(55)\n  [45]=>\n  int(57)\n  [46]=>\n  int(58)\n  [47]=>\n  int(59)\n  [48]=>\n  int(60)\n  [49]=>\n  int(62)\n  [50]=>\n  int(63)\n  [51]=>\n  int(64)\n  [52]=>\n  int(65)\n  [53]=>\n  int(67)\n  [54]=>\n  int(68)\n  [55]=>\n  int(69)\n  [56]=>\n  int(70)\n  [57]=>\n  int(72)\n  [58]=>\n  int(73)\n  [59]=>\n  int(74)\n  [60]=>\n  int(75)\n  [61]=>\n  int(77)\n  [62]=>\n  int(78)\n  [63]=>\n  int(79)\n  [64]=>\n  int(80)\n  [65]=>\n  int(82)\n  [66]=>\n  int(83)\n  [67]=>\n  int(84)\n  [68]=>\n  int(85)\n  [69]=>\n  int(87)\n  [70]=>\n  int(88)\n  [71]=>\n  int(89)\n  [72]=>\n  int(90)\n  [73]=>\n  int(92)\n  [74]=>\n  int(93)\n  [75]=>\n  int(94)\n  [76]=>\n  int(95)\n  [77]=>\n  int(97)\n  [78]=>\n  int(98)\n  [79]=>\n  int(99)\n  [80]=>\n  int(100)\n  [81]=>\n  int(102)\n  [82]=>\n  int(103)\n  [83]=>\n  int(104)\n  [84]=>\n  int(105)\n  [85]=>\n  int(107)\n  [86]=>\n  int(108)\n  [87]=>\n  int(109)\n  [88]=>\n  int(110)\n  [89]=>\n  int(112)\n  [90]=>\n  int(113)\n  [91]=>\n  int(114)\n  [92]=>\n  int(115)\n  [93]=>\n  int(117)\n  [94]=>\n  int(118)\n  [95]=>\n  int(119)\n  [96]=>\n  int(120)\n  [97]=>\n  int(122)\n  [98]=>\n  int(123)\n  [99]=>\n  int(124)\n  [100]=>\n  int(125)\n  [101]=>\n  int(127)\n  [102]=>\n  int(128)\n  [103]=>\n  int(129)\n  [104]=>\n  int(130)\n  [105]=>\n  int(132)\n  [106]=>\n  int(133)\n  [107]=>\n  int(134)\n  [108]=>\n  int(135)\n  [109]=>\n  int(137)\n  [110]=>\n  int(138)\n  [111]=>\n  int(139)\n  [112]=>\n  int(140)\n  [113]=>\n  int(142)\n  [114]=>\n  int(143)\n  [115]=>\n  int(144)\n  [116]=>\n  int(145)\n  [117]=>\n  int(147)\n  [118]=>\n  int(148)\n  [119]=>\n  int(149)\n  [120]=>\n  int(150)\n  [121]=>\n  int(152)\n  [122]=>\n  int(153)\n  [123]=>\n  int(154)\n  [124]=>\n  int(155)\n  [125]=>\n  int(157)\n  [126]=>\n  int(158)\n  [127]=>\n  int(159)\n  [128]=>\n  int(160)\n  [129]=>\n  int(162)\n  [130]=>\n  int(163)\n  [131]=>\n  int(164)\n  [132]=>\n  int(165)\n  [133]=>\n  int(167)\n  [134]=>\n  int(168)\n  [135]=>\n  int(169)\n  [136]=>\n  int(170)\n  [137]=>\n  int(172)\n  [138]=>\n  int(173)\n  [139]=>\n  int(174)\n  [140]=>\n  int(175)\n  [141]=>\n  int(177)\n  [142]=>\n  int(178)\n  [143]=>\n  int(179)\n  [144]=>\n  int(180)\n  [145]=>\n  int(182)\n  [146]=>\n  int(183)\n  [147]=>\n  int(184)\n  [148]=>\n  int(185)\n  [149]=>\n  int(187)\n  [150]=>\n  int(188)\n  [151]=>\n  int(189)\n  [152]=>\n  int(190)\n  [153]=>\n  int(192)\n  [154]=>\n  int(193)\n  [155]=>\n  int(194)\n  [156]=>\n  int(195)\n  [157]=>\n  int(197)\n  [158]=>\n  int(198)\n  [159]=>\n  int(199)\n  [160]=>\n  int(200)\n  [161]=>\n  int(202)\n  [162]=>\n  int(203)\n  [163]=>\n  int(204)\n  [164]=>\n  int(205)\n  [165]=>\n  int(207)\n  [166]=>\n  int(208)\n  [167]=>\n  int(209)\n  [168]=>\n  int(210)\n  [169]=>\n  int(212)\n  [170]=>\n  int(213)\n  [171]=>\n  int(214)\n  [172]=>\n  int(215)\n  [173]=>\n  int(217)\n  [174]=>\n  int(218)\n  [175]=>\n  int(219)\n  [176]=>\n  int(220)\n  [177]=>\n  int(222)\n  [178]=>\n  int(223)\n  [179]=>\n  int(224)\n  [180]=>\n  int(225)\n  [181]=>\n  int(227)\n  [182]=>\n  int(228)\n  [183]=>\n  int(229)\n  [184]=>\n  int(230)\n  [185]=>\n  int(232)\n  [186]=>\n  int(233)\n  [187]=>\n  int(234)\n  [188]=>\n  int(235)\n  [189]=>\n  int(237)\n  [190]=>\n  int(238)\n  [191]=>\n  int(239)\n  [192]=>\n  int(240)\n  [193]=>\n  int(242)\n  [194]=>\n  int(243)\n  [195]=>\n  int(244)\n  [196]=>\n  int(245)\n  [197]=>\n  int(247)\n  [198]=>\n  int(248)\n  [199]=>\n  int(249)\n  [200]=>\n  int(250)\n}\nint(0)\nint(-1)\nbool(false)\nint(0)\nint(2)\nint(-1)\nbool(true)\nint(0)\nint(2)\nint(-1)\nbool(false)\nint(2)\nint(3)\nint(0)\nbool(true)\nint(2)\nint(5)\nint(3)\nbool(true)\nint(4)\nint(7)\nint(4)\nbool(true)\nint(5)\nint(-1)\nint(249)\nbool(true)\nint(250)\nint(-1)\nint(250)\nbool(false)\nint(250)\nint(-1)\nint(2)\nint(2)\nstring(250) \"\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\xc3\xa9abc\"\nint(2)\nint(3)\n", 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn idna_unicode() {
    super::Case::new("intl/idna_unicode.php", r#"<?php
// requires: intl

foreach ([
    'ẞ.de', 'ς.de', '例え。テスト', 'xn--zca.de', 'xn--a-', 'xn--!',
    "a.\u{200d}", "é.\u{200d}", "a\u{200c}b", "क्\u{200d}ष",
    "aא", "א.1", "a·b", "l·l", "٠۰", "a・b", "カ・ナ",
    "\u{0301}a", "\u{e000}", "\xff.de", str_repeat('é', 1001),
] as $domain) {
    foreach (['idn_to_ascii', 'idn_to_utf8'] as $convert) {
        foreach ([0, 2, 4, 8, 16, 32, 64, 126] as $options) {
            $value = $convert($domain, $options, INTL_IDNA_VARIANT_UTS46, $info);
            echo json_encode([$value, $info, intl_get_error_code()]), "\n";
        }
    }
}
"#)
        .check(r#"["ss.de",{"result":"ss.de","isTransitionalDifferent":true,"errors":0},0]
["ss.de",{"result":"ss.de","isTransitionalDifferent":true,"errors":0},0]
["ss.de",{"result":"ss.de","isTransitionalDifferent":true,"errors":0},0]
["ss.de",{"result":"ss.de","isTransitionalDifferent":true,"errors":0},0]
["xn--zca.de",{"result":"xn--zca.de","isTransitionalDifferent":true,"errors":0},0]
["ss.de",{"result":"ss.de","isTransitionalDifferent":true,"errors":0},0]
["ss.de",{"result":"ss.de","isTransitionalDifferent":true,"errors":0},0]
["xn--zca.de",{"result":"xn--zca.de","isTransitionalDifferent":true,"errors":0},0]
["ss.de",{"result":"ss.de","isTransitionalDifferent":true,"errors":0},0]
["ss.de",{"result":"ss.de","isTransitionalDifferent":true,"errors":0},0]
["ss.de",{"result":"ss.de","isTransitionalDifferent":true,"errors":0},0]
["ss.de",{"result":"ss.de","isTransitionalDifferent":true,"errors":0},0]
["ss.de",{"result":"ss.de","isTransitionalDifferent":true,"errors":0},0]
["\u00df.de",{"result":"\u00df.de","isTransitionalDifferent":true,"errors":0},0]
["ss.de",{"result":"ss.de","isTransitionalDifferent":true,"errors":0},0]
["\u00df.de",{"result":"\u00df.de","isTransitionalDifferent":true,"errors":0},0]
["xn--4xa.de",{"result":"xn--4xa.de","isTransitionalDifferent":true,"errors":0},0]
["xn--4xa.de",{"result":"xn--4xa.de","isTransitionalDifferent":true,"errors":0},0]
["xn--4xa.de",{"result":"xn--4xa.de","isTransitionalDifferent":true,"errors":0},0]
["xn--4xa.de",{"result":"xn--4xa.de","isTransitionalDifferent":true,"errors":0},0]
["xn--3xa.de",{"result":"xn--3xa.de","isTransitionalDifferent":true,"errors":0},0]
["xn--4xa.de",{"result":"xn--4xa.de","isTransitionalDifferent":true,"errors":0},0]
["xn--4xa.de",{"result":"xn--4xa.de","isTransitionalDifferent":true,"errors":0},0]
["xn--3xa.de",{"result":"xn--3xa.de","isTransitionalDifferent":true,"errors":0},0]
["\u03c3.de",{"result":"\u03c3.de","isTransitionalDifferent":true,"errors":0},0]
["\u03c3.de",{"result":"\u03c3.de","isTransitionalDifferent":true,"errors":0},0]
["\u03c3.de",{"result":"\u03c3.de","isTransitionalDifferent":true,"errors":0},0]
["\u03c3.de",{"result":"\u03c3.de","isTransitionalDifferent":true,"errors":0},0]
["\u03c3.de",{"result":"\u03c3.de","isTransitionalDifferent":true,"errors":0},0]
["\u03c2.de",{"result":"\u03c2.de","isTransitionalDifferent":true,"errors":0},0]
["\u03c3.de",{"result":"\u03c3.de","isTransitionalDifferent":true,"errors":0},0]
["\u03c2.de",{"result":"\u03c2.de","isTransitionalDifferent":true,"errors":0},0]
["xn--r8jz45g.xn--zckzah",{"result":"xn--r8jz45g.xn--zckzah","isTransitionalDifferent":false,"errors":0},0]
["xn--r8jz45g.xn--zckzah",{"result":"xn--r8jz45g.xn--zckzah","isTransitionalDifferent":false,"errors":0},0]
["xn--r8jz45g.xn--zckzah",{"result":"xn--r8jz45g.xn--zckzah","isTransitionalDifferent":false,"errors":0},0]
["xn--r8jz45g.xn--zckzah",{"result":"xn--r8jz45g.xn--zckzah","isTransitionalDifferent":false,"errors":0},0]
["xn--r8jz45g.xn--zckzah",{"result":"xn--r8jz45g.xn--zckzah","isTransitionalDifferent":false,"errors":0},0]
["xn--r8jz45g.xn--zckzah",{"result":"xn--r8jz45g.xn--zckzah","isTransitionalDifferent":false,"errors":0},0]
["xn--r8jz45g.xn--zckzah",{"result":"xn--r8jz45g.xn--zckzah","isTransitionalDifferent":false,"errors":0},0]
["xn--r8jz45g.xn--zckzah",{"result":"xn--r8jz45g.xn--zckzah","isTransitionalDifferent":false,"errors":0},0]
["\u4f8b\u3048.\u30c6\u30b9\u30c8",{"result":"\u4f8b\u3048.\u30c6\u30b9\u30c8","isTransitionalDifferent":false,"errors":0},0]
["\u4f8b\u3048.\u30c6\u30b9\u30c8",{"result":"\u4f8b\u3048.\u30c6\u30b9\u30c8","isTransitionalDifferent":false,"errors":0},0]
["\u4f8b\u3048.\u30c6\u30b9\u30c8",{"result":"\u4f8b\u3048.\u30c6\u30b9\u30c8","isTransitionalDifferent":false,"errors":0},0]
["\u4f8b\u3048.\u30c6\u30b9\u30c8",{"result":"\u4f8b\u3048.\u30c6\u30b9\u30c8","isTransitionalDifferent":false,"errors":0},0]
["\u4f8b\u3048.\u30c6\u30b9\u30c8",{"result":"\u4f8b\u3048.\u30c6\u30b9\u30c8","isTransitionalDifferent":false,"errors":0},0]
["\u4f8b\u3048.\u30c6\u30b9\u30c8",{"result":"\u4f8b\u3048.\u30c6\u30b9\u30c8","isTransitionalDifferent":false,"errors":0},0]
["\u4f8b\u3048.\u30c6\u30b9\u30c8",{"result":"\u4f8b\u3048.\u30c6\u30b9\u30c8","isTransitionalDifferent":false,"errors":0},0]
["\u4f8b\u3048.\u30c6\u30b9\u30c8",{"result":"\u4f8b\u3048.\u30c6\u30b9\u30c8","isTransitionalDifferent":false,"errors":0},0]
["xn--zca.de",{"result":"xn--zca.de","isTransitionalDifferent":false,"errors":0},0]
["xn--zca.de",{"result":"xn--zca.de","isTransitionalDifferent":false,"errors":0},0]
["xn--zca.de",{"result":"xn--zca.de","isTransitionalDifferent":false,"errors":0},0]
["xn--zca.de",{"result":"xn--zca.de","isTransitionalDifferent":false,"errors":0},0]
["xn--zca.de",{"result":"xn--zca.de","isTransitionalDifferent":false,"errors":0},0]
["xn--zca.de",{"result":"xn--zca.de","isTransitionalDifferent":false,"errors":0},0]
["xn--zca.de",{"result":"xn--zca.de","isTransitionalDifferent":false,"errors":0},0]
["xn--zca.de",{"result":"xn--zca.de","isTransitionalDifferent":false,"errors":0},0]
["\u00df.de",{"result":"\u00df.de","isTransitionalDifferent":false,"errors":0},0]
["\u00df.de",{"result":"\u00df.de","isTransitionalDifferent":false,"errors":0},0]
["\u00df.de",{"result":"\u00df.de","isTransitionalDifferent":false,"errors":0},0]
["\u00df.de",{"result":"\u00df.de","isTransitionalDifferent":false,"errors":0},0]
["\u00df.de",{"result":"\u00df.de","isTransitionalDifferent":false,"errors":0},0]
["\u00df.de",{"result":"\u00df.de","isTransitionalDifferent":false,"errors":0},0]
["\u00df.de",{"result":"\u00df.de","isTransitionalDifferent":false,"errors":0},0]
["\u00df.de",{"result":"\u00df.de","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--a-\ufffd","isTransitionalDifferent":false,"errors":1024},0]
[false,{"result":"xn--!","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--\ufffd","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--!","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--!","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--!","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--!","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--!","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--\ufffd","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--!","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--\ufffd","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--!","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--!","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--!","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--!","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--!","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"xn--\ufffd","isTransitionalDifferent":false,"errors":256},0]
[false,{"result":"a.","isTransitionalDifferent":true,"errors":1},0]
[false,{"result":"a.","isTransitionalDifferent":true,"errors":1},0]
[false,{"result":"a.","isTransitionalDifferent":true,"errors":1},0]
[false,{"result":"a.","isTransitionalDifferent":true,"errors":1},0]
["a.xn--1ug",{"result":"a.xn--1ug","isTransitionalDifferent":true,"errors":0},0]
[false,{"result":"a.","isTransitionalDifferent":true,"errors":1},0]
[false,{"result":"a.","isTransitionalDifferent":true,"errors":1},0]
[false,{"result":"a.xn--1ug","isTransitionalDifferent":true,"errors":4096},0]
[false,{"result":"a.","isTransitionalDifferent":true,"errors":1},0]
[false,{"result":"a.","isTransitionalDifferent":true,"errors":1},0]
[false,{"result":"a.","isTransitionalDifferent":true,"errors":1},0]
[false,{"result":"a.","isTransitionalDifferent":true,"errors":1},0]
[false,{"result":"a.","isTransitionalDifferent":true,"errors":1},0]
["a.\u200d",{"result":"a.\u200d","isTransitionalDifferent":true,"errors":0},0]
[false,{"result":"a.","isTransitionalDifferent":true,"errors":1},0]
[false,{"result":"a.\u200d","isTransitionalDifferent":true,"errors":4096},0]
["xn--9ca.",{"result":"xn--9ca.","isTransitionalDifferent":true,"errors":0},0]
["xn--9ca.",{"result":"xn--9ca.","isTransitionalDifferent":true,"errors":0},0]
["xn--9ca.",{"result":"xn--9ca.","isTransitionalDifferent":true,"errors":0},0]
["xn--9ca.",{"result":"xn--9ca.","isTransitionalDifferent":true,"errors":0},0]
["xn--9ca.xn--1ug",{"result":"xn--9ca.xn--1ug","isTransitionalDifferent":true,"errors":0},0]
["xn--9ca.",{"result":"xn--9ca.","isTransitionalDifferent":true,"errors":0},0]
["xn--9ca.",{"result":"xn--9ca.","isTransitionalDifferent":true,"errors":0},0]
[false,{"result":"xn--9ca.xn--1ug","isTransitionalDifferent":true,"errors":4096},0]
["\u00e9.",{"result":"\u00e9.","isTransitionalDifferent":true,"errors":0},0]
["\u00e9.",{"result":"\u00e9.","isTransitionalDifferent":true,"errors":0},0]
["\u00e9.",{"result":"\u00e9.","isTransitionalDifferent":true,"errors":0},0]
["\u00e9.",{"result":"\u00e9.","isTransitionalDifferent":true,"errors":0},0]
["\u00e9.",{"result":"\u00e9.","isTransitionalDifferent":true,"errors":0},0]
["\u00e9.\u200d",{"result":"\u00e9.\u200d","isTransitionalDifferent":true,"errors":0},0]
["\u00e9.",{"result":"\u00e9.","isTransitionalDifferent":true,"errors":0},0]
[false,{"result":"\u00e9.\u200d","isTransitionalDifferent":true,"errors":4096},0]
["ab",{"result":"ab","isTransitionalDifferent":true,"errors":0},0]
["ab",{"result":"ab","isTransitionalDifferent":true,"errors":0},0]
["ab",{"result":"ab","isTransitionalDifferent":true,"errors":0},0]
["ab",{"result":"ab","isTransitionalDifferent":true,"errors":0},0]
["xn--ab-j1t",{"result":"xn--ab-j1t","isTransitionalDifferent":true,"errors":0},0]
["ab",{"result":"ab","isTransitionalDifferent":true,"errors":0},0]
["ab",{"result":"ab","isTransitionalDifferent":true,"errors":0},0]
[false,{"result":"xn--ab-j1t","isTransitionalDifferent":true,"errors":4096},0]
["ab",{"result":"ab","isTransitionalDifferent":true,"errors":0},0]
["ab",{"result":"ab","isTransitionalDifferent":true,"errors":0},0]
["ab",{"result":"ab","isTransitionalDifferent":true,"errors":0},0]
["ab",{"result":"ab","isTransitionalDifferent":true,"errors":0},0]
["ab",{"result":"ab","isTransitionalDifferent":true,"errors":0},0]
["a\u200cb",{"result":"a\u200cb","isTransitionalDifferent":true,"errors":0},0]
["ab",{"result":"ab","isTransitionalDifferent":true,"errors":0},0]
[false,{"result":"a\u200cb","isTransitionalDifferent":true,"errors":4096},0]
["xn--11b2ezc",{"result":"xn--11b2ezc","isTransitionalDifferent":true,"errors":0},0]
["xn--11b2ezc",{"result":"xn--11b2ezc","isTransitionalDifferent":true,"errors":0},0]
["xn--11b2ezc",{"result":"xn--11b2ezc","isTransitionalDifferent":true,"errors":0},0]
["xn--11b2ezc",{"result":"xn--11b2ezc","isTransitionalDifferent":true,"errors":0},0]
["xn--11b2ezcw70k",{"result":"xn--11b2ezcw70k","isTransitionalDifferent":true,"errors":0},0]
["xn--11b2ezc",{"result":"xn--11b2ezc","isTransitionalDifferent":true,"errors":0},0]
["xn--11b2ezc",{"result":"xn--11b2ezc","isTransitionalDifferent":true,"errors":0},0]
["xn--11b2ezcw70k",{"result":"xn--11b2ezcw70k","isTransitionalDifferent":true,"errors":0},0]
["\u0915\u094d\u0937",{"result":"\u0915\u094d\u0937","isTransitionalDifferent":true,"errors":0},0]
["\u0915\u094d\u0937",{"result":"\u0915\u094d\u0937","isTransitionalDifferent":true,"errors":0},0]
["\u0915\u094d\u0937",{"result":"\u0915\u094d\u0937","isTransitionalDifferent":true,"errors":0},0]
["\u0915\u094d\u0937",{"result":"\u0915\u094d\u0937","isTransitionalDifferent":true,"errors":0},0]
["\u0915\u094d\u0937",{"result":"\u0915\u094d\u0937","isTransitionalDifferent":true,"errors":0},0]
["\u0915\u094d\u200d\u0937",{"result":"\u0915\u094d\u200d\u0937","isTransitionalDifferent":true,"errors":0},0]
["\u0915\u094d\u0937",{"result":"\u0915\u094d\u0937","isTransitionalDifferent":true,"errors":0},0]
["\u0915\u094d\u200d\u0937",{"result":"\u0915\u094d\u200d\u0937","isTransitionalDifferent":true,"errors":0},0]
["xn--a-0hc",{"result":"xn--a-0hc","isTransitionalDifferent":false,"errors":0},0]
["xn--a-0hc",{"result":"xn--a-0hc","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"xn--a-0hc","isTransitionalDifferent":false,"errors":2048},0]
["xn--a-0hc",{"result":"xn--a-0hc","isTransitionalDifferent":false,"errors":0},0]
["xn--a-0hc",{"result":"xn--a-0hc","isTransitionalDifferent":false,"errors":0},0]
["xn--a-0hc",{"result":"xn--a-0hc","isTransitionalDifferent":false,"errors":0},0]
["xn--a-0hc",{"result":"xn--a-0hc","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"xn--a-0hc","isTransitionalDifferent":false,"errors":2048},0]
["a\u05d0",{"result":"a\u05d0","isTransitionalDifferent":false,"errors":0},0]
["a\u05d0",{"result":"a\u05d0","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"a\u05d0","isTransitionalDifferent":false,"errors":2048},0]
["a\u05d0",{"result":"a\u05d0","isTransitionalDifferent":false,"errors":0},0]
["a\u05d0",{"result":"a\u05d0","isTransitionalDifferent":false,"errors":0},0]
["a\u05d0",{"result":"a\u05d0","isTransitionalDifferent":false,"errors":0},0]
["a\u05d0",{"result":"a\u05d0","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"a\u05d0","isTransitionalDifferent":false,"errors":2048},0]
["xn--4db.1",{"result":"xn--4db.1","isTransitionalDifferent":false,"errors":0},0]
["xn--4db.1",{"result":"xn--4db.1","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"xn--4db.1","isTransitionalDifferent":false,"errors":2048},0]
["xn--4db.1",{"result":"xn--4db.1","isTransitionalDifferent":false,"errors":0},0]
["xn--4db.1",{"result":"xn--4db.1","isTransitionalDifferent":false,"errors":0},0]
["xn--4db.1",{"result":"xn--4db.1","isTransitionalDifferent":false,"errors":0},0]
["xn--4db.1",{"result":"xn--4db.1","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"xn--4db.1","isTransitionalDifferent":false,"errors":2048},0]
["\u05d0.1",{"result":"\u05d0.1","isTransitionalDifferent":false,"errors":0},0]
["\u05d0.1",{"result":"\u05d0.1","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"\u05d0.1","isTransitionalDifferent":false,"errors":2048},0]
["\u05d0.1",{"result":"\u05d0.1","isTransitionalDifferent":false,"errors":0},0]
["\u05d0.1",{"result":"\u05d0.1","isTransitionalDifferent":false,"errors":0},0]
["\u05d0.1",{"result":"\u05d0.1","isTransitionalDifferent":false,"errors":0},0]
["\u05d0.1",{"result":"\u05d0.1","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"\u05d0.1","isTransitionalDifferent":false,"errors":2048},0]
["xn--ab-0ea",{"result":"xn--ab-0ea","isTransitionalDifferent":false,"errors":0},0]
["xn--ab-0ea",{"result":"xn--ab-0ea","isTransitionalDifferent":false,"errors":0},0]
["xn--ab-0ea",{"result":"xn--ab-0ea","isTransitionalDifferent":false,"errors":0},0]
["xn--ab-0ea",{"result":"xn--ab-0ea","isTransitionalDifferent":false,"errors":0},0]
["xn--ab-0ea",{"result":"xn--ab-0ea","isTransitionalDifferent":false,"errors":0},0]
["xn--ab-0ea",{"result":"xn--ab-0ea","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"xn--ab-0ea","isTransitionalDifferent":false,"errors":8192},0]
[false,{"result":"xn--ab-0ea","isTransitionalDifferent":false,"errors":8192},0]
["a\u00b7b",{"result":"a\u00b7b","isTransitionalDifferent":false,"errors":0},0]
["a\u00b7b",{"result":"a\u00b7b","isTransitionalDifferent":false,"errors":0},0]
["a\u00b7b",{"result":"a\u00b7b","isTransitionalDifferent":false,"errors":0},0]
["a\u00b7b",{"result":"a\u00b7b","isTransitionalDifferent":false,"errors":0},0]
["a\u00b7b",{"result":"a\u00b7b","isTransitionalDifferent":false,"errors":0},0]
["a\u00b7b",{"result":"a\u00b7b","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"a\u00b7b","isTransitionalDifferent":false,"errors":8192},0]
[false,{"result":"a\u00b7b","isTransitionalDifferent":false,"errors":8192},0]
["xn--ll-0ea",{"result":"xn--ll-0ea","isTransitionalDifferent":false,"errors":0},0]
["xn--ll-0ea",{"result":"xn--ll-0ea","isTransitionalDifferent":false,"errors":0},0]
["xn--ll-0ea",{"result":"xn--ll-0ea","isTransitionalDifferent":false,"errors":0},0]
["xn--ll-0ea",{"result":"xn--ll-0ea","isTransitionalDifferent":false,"errors":0},0]
["xn--ll-0ea",{"result":"xn--ll-0ea","isTransitionalDifferent":false,"errors":0},0]
["xn--ll-0ea",{"result":"xn--ll-0ea","isTransitionalDifferent":false,"errors":0},0]
["xn--ll-0ea",{"result":"xn--ll-0ea","isTransitionalDifferent":false,"errors":0},0]
["xn--ll-0ea",{"result":"xn--ll-0ea","isTransitionalDifferent":false,"errors":0},0]
["l\u00b7l",{"result":"l\u00b7l","isTransitionalDifferent":false,"errors":0},0]
["l\u00b7l",{"result":"l\u00b7l","isTransitionalDifferent":false,"errors":0},0]
["l\u00b7l",{"result":"l\u00b7l","isTransitionalDifferent":false,"errors":0},0]
["l\u00b7l",{"result":"l\u00b7l","isTransitionalDifferent":false,"errors":0},0]
["l\u00b7l",{"result":"l\u00b7l","isTransitionalDifferent":false,"errors":0},0]
["l\u00b7l",{"result":"l\u00b7l","isTransitionalDifferent":false,"errors":0},0]
["l\u00b7l",{"result":"l\u00b7l","isTransitionalDifferent":false,"errors":0},0]
["l\u00b7l",{"result":"l\u00b7l","isTransitionalDifferent":false,"errors":0},0]
["xn--8hb20a",{"result":"xn--8hb20a","isTransitionalDifferent":false,"errors":0},0]
["xn--8hb20a",{"result":"xn--8hb20a","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"xn--8hb20a","isTransitionalDifferent":false,"errors":2048},0]
["xn--8hb20a",{"result":"xn--8hb20a","isTransitionalDifferent":false,"errors":0},0]
["xn--8hb20a",{"result":"xn--8hb20a","isTransitionalDifferent":false,"errors":0},0]
["xn--8hb20a",{"result":"xn--8hb20a","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"xn--8hb20a","isTransitionalDifferent":false,"errors":16384},0]
[false,{"result":"xn--8hb20a","isTransitionalDifferent":false,"errors":18432},0]
["\u0660\u06f0",{"result":"\u0660\u06f0","isTransitionalDifferent":false,"errors":0},0]
["\u0660\u06f0",{"result":"\u0660\u06f0","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"\u0660\u06f0","isTransitionalDifferent":false,"errors":2048},0]
["\u0660\u06f0",{"result":"\u0660\u06f0","isTransitionalDifferent":false,"errors":0},0]
["\u0660\u06f0",{"result":"\u0660\u06f0","isTransitionalDifferent":false,"errors":0},0]
["\u0660\u06f0",{"result":"\u0660\u06f0","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"\u0660\u06f0","isTransitionalDifferent":false,"errors":16384},0]
[false,{"result":"\u0660\u06f0","isTransitionalDifferent":false,"errors":18432},0]
["xn--ab-3n4a",{"result":"xn--ab-3n4a","isTransitionalDifferent":false,"errors":0},0]
["xn--ab-3n4a",{"result":"xn--ab-3n4a","isTransitionalDifferent":false,"errors":0},0]
["xn--ab-3n4a",{"result":"xn--ab-3n4a","isTransitionalDifferent":false,"errors":0},0]
["xn--ab-3n4a",{"result":"xn--ab-3n4a","isTransitionalDifferent":false,"errors":0},0]
["xn--ab-3n4a",{"result":"xn--ab-3n4a","isTransitionalDifferent":false,"errors":0},0]
["xn--ab-3n4a",{"result":"xn--ab-3n4a","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"xn--ab-3n4a","isTransitionalDifferent":false,"errors":8192},0]
[false,{"result":"xn--ab-3n4a","isTransitionalDifferent":false,"errors":8192},0]
["a\u30fbb",{"result":"a\u30fbb","isTransitionalDifferent":false,"errors":0},0]
["a\u30fbb",{"result":"a\u30fbb","isTransitionalDifferent":false,"errors":0},0]
["a\u30fbb",{"result":"a\u30fbb","isTransitionalDifferent":false,"errors":0},0]
["a\u30fbb",{"result":"a\u30fbb","isTransitionalDifferent":false,"errors":0},0]
["a\u30fbb",{"result":"a\u30fbb","isTransitionalDifferent":false,"errors":0},0]
["a\u30fbb",{"result":"a\u30fbb","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"a\u30fbb","isTransitionalDifferent":false,"errors":8192},0]
[false,{"result":"a\u30fbb","isTransitionalDifferent":false,"errors":8192},0]
["xn--lck2c6g",{"result":"xn--lck2c6g","isTransitionalDifferent":false,"errors":0},0]
["xn--lck2c6g",{"result":"xn--lck2c6g","isTransitionalDifferent":false,"errors":0},0]
["xn--lck2c6g",{"result":"xn--lck2c6g","isTransitionalDifferent":false,"errors":0},0]
["xn--lck2c6g",{"result":"xn--lck2c6g","isTransitionalDifferent":false,"errors":0},0]
["xn--lck2c6g",{"result":"xn--lck2c6g","isTransitionalDifferent":false,"errors":0},0]
["xn--lck2c6g",{"result":"xn--lck2c6g","isTransitionalDifferent":false,"errors":0},0]
["xn--lck2c6g",{"result":"xn--lck2c6g","isTransitionalDifferent":false,"errors":0},0]
["xn--lck2c6g",{"result":"xn--lck2c6g","isTransitionalDifferent":false,"errors":0},0]
["\u30ab\u30fb\u30ca",{"result":"\u30ab\u30fb\u30ca","isTransitionalDifferent":false,"errors":0},0]
["\u30ab\u30fb\u30ca",{"result":"\u30ab\u30fb\u30ca","isTransitionalDifferent":false,"errors":0},0]
["\u30ab\u30fb\u30ca",{"result":"\u30ab\u30fb\u30ca","isTransitionalDifferent":false,"errors":0},0]
["\u30ab\u30fb\u30ca",{"result":"\u30ab\u30fb\u30ca","isTransitionalDifferent":false,"errors":0},0]
["\u30ab\u30fb\u30ca",{"result":"\u30ab\u30fb\u30ca","isTransitionalDifferent":false,"errors":0},0]
["\u30ab\u30fb\u30ca",{"result":"\u30ab\u30fb\u30ca","isTransitionalDifferent":false,"errors":0},0]
["\u30ab\u30fb\u30ca",{"result":"\u30ab\u30fb\u30ca","isTransitionalDifferent":false,"errors":0},0]
["\u30ab\u30fb\u30ca",{"result":"\u30ab\u30fb\u30ca","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffda","isTransitionalDifferent":false,"errors":64},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"\ufffd.de","isTransitionalDifferent":false,"errors":128},0]
[false,[],31]
[false,[],31]
[false,[],31]
[false,[],31]
[false,[],31]
[false,[],31]
[false,[],31]
[false,[],31]
[false,[],0]
[false,[],0]
[false,[],0]
[false,[],0]
[false,[],0]
[false,[],0]
[false,[],0]
[false,[],0]
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn intlchar_character_names() {
    super::Case::new("intl/intlchar_character_names.php", r#"<?php
foreach ([0, 65, 0x1A2, 0x378, 0x4E00, 0xAC00, 0xD7A3, 0xD800, 0xE000, 0xFDD0, 0x10FFFF] as $cp) {
    foreach ([-1, 0, 1, 2, 3, 4] as $choice) {
        var_dump(IntlChar::charName($cp, $choice), intl_get_error_code());
    }
}
foreach ([[0x1a1, 0x1a4, 3], [0x377, 0x37c, 2], [0x4e00, 0x4e03, 0], [65, 67, 4]] as [$start, $limit, $choice]) {
    var_dump(IntlChar::enumCharNames($start, $limit, function (...$args) {
        echo json_encode($args), "\n";
        return false;
    }, $choice), intl_get_error_message());
}
foreach ([
    ["Latin_Capital_Letter_A", 0], ["hangul jungseong o-e", 0], ["hangul jungseong oe", 0],
    ["HANGUL SYLLABLE GA", 2], ["CJK UNIFIED IDEOGRAPH-0004E00", 0],
    ["CJK COMPATIBILITY IDEOGRAPH-0F900", 0], ["<UPPERCASE LETTER-00000041>", 2],
    ["<lead surrogate-d800>", 2], ["<unassigned-00000041>", 2], ["LATIN CAPITAL LETTER GHA", 3],
    ["Latin Capital Letter A\0ignored", 0], ["Latin\tCapital Letter A", 0], ["", 0], ["A", 4],
] as [$name, $choice]) {
    var_dump(IntlChar::charFromName($name, $choice), intl_get_error_code());
}
"#)
        .check(r#"string(0) ""
int(0)
string(0) ""
int(0)
string(0) ""
int(0)
string(14) "<control-0000>"
int(0)
string(0) ""
int(0)
NULL
int(1)
string(0) ""
int(0)
string(22) "LATIN CAPITAL LETTER A"
int(0)
string(0) ""
int(0)
string(22) "LATIN CAPITAL LETTER A"
int(0)
string(0) ""
int(0)
NULL
int(1)
string(0) ""
int(0)
string(23) "LATIN CAPITAL LETTER OI"
int(0)
string(0) ""
int(0)
string(23) "LATIN CAPITAL LETTER OI"
int(0)
string(24) "LATIN CAPITAL LETTER GHA"
int(0)
NULL
int(1)
string(0) ""
int(0)
string(0) ""
int(0)
string(0) ""
int(0)
string(17) "<unassigned-0378>"
int(0)
string(0) ""
int(0)
NULL
int(1)
string(0) ""
int(0)
string(26) "CJK UNIFIED IDEOGRAPH-4E00"
int(0)
string(0) ""
int(0)
string(26) "CJK UNIFIED IDEOGRAPH-4E00"
int(0)
string(0) ""
int(0)
NULL
int(1)
string(0) ""
int(0)
string(18) "HANGUL SYLLABLE GA"
int(0)
string(0) ""
int(0)
string(18) "HANGUL SYLLABLE GA"
int(0)
string(0) ""
int(0)
NULL
int(1)
string(0) ""
int(0)
string(19) "HANGUL SYLLABLE HIH"
int(0)
string(0) ""
int(0)
string(19) "HANGUL SYLLABLE HIH"
int(0)
string(0) ""
int(0)
NULL
int(1)
string(0) ""
int(0)
string(0) ""
int(0)
string(0) ""
int(0)
string(21) "<lead surrogate-D800>"
int(0)
string(0) ""
int(0)
NULL
int(1)
string(0) ""
int(0)
string(0) ""
int(0)
string(0) ""
int(0)
string(23) "<private use area-E000>"
int(0)
string(0) ""
int(0)
NULL
int(1)
string(0) ""
int(0)
string(0) ""
int(0)
string(0) ""
int(0)
string(19) "<noncharacter-FDD0>"
int(0)
string(0) ""
int(0)
NULL
int(1)
string(0) ""
int(0)
string(0) ""
int(0)
string(0) ""
int(0)
string(21) "<noncharacter-10FFFF>"
int(0)
string(0) ""
int(0)
NULL
int(1)
[418,3,"LATIN CAPITAL LETTER GHA"]
[419,3,"LATIN SMALL LETTER GHA"]
bool(true)
string(12) "U_ZERO_ERROR"
[887,2,"GREEK SMALL LETTER PAMPHYLIAN DIGAMMA"]
[888,2,"<unassigned-0378>"]
[889,2,"<unassigned-0379>"]
[890,2,"GREEK YPOGEGRAMMENI"]
[891,2,"GREEK SMALL REVERSED LUNATE SIGMA SYMBOL"]
bool(true)
string(12) "U_ZERO_ERROR"
[19968,0,"CJK UNIFIED IDEOGRAPH-4E00"]
[19969,0,"CJK UNIFIED IDEOGRAPH-4E01"]
[19970,0,"CJK UNIFIED IDEOGRAPH-4E02"]
bool(true)
string(12) "U_ZERO_ERROR"
bool(false)
string(24) "U_ILLEGAL_ARGUMENT_ERROR"
int(65)
int(0)
int(4480)
int(0)
int(4460)
int(0)
int(44032)
int(0)
int(19968)
int(0)
NULL
int(12)
int(65)
int(0)
int(55296)
int(0)
NULL
int(12)
int(418)
int(0)
int(65)
int(0)
NULL
int(12)
NULL
int(1)
NULL
int(1)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn intlchar_metadata() {
    super::Case::new("intl/intlchar_metadata.php", r#"<?php
var_dump(IntlChar::getUnicodeVersion());
foreach ([0x41, 0x37A, 0x3D2, 0x1D2C, 0xD800, 0x10FFFF, 0x11DE0, -1] as $cp) {
    var_dump(IntlChar::charAge($cp), intl_get_error_message());
    var_dump(IntlChar::getFC_NFKC_Closure($cp), intl_get_error_message());
}
foreach ([-1, 0, 0x1000, 0x1001, 0x100A, 0x7000, 0x8000, 0x100001001] as $property) {
    var_dump(IntlChar::getIntPropertyMinValue($property), IntlChar::getIntPropertyMaxValue($property));
}
foreach ([[35, 36], [9, 266], [0x100000009, 10], [36, 36], [0, 1], [-1, 10]] as [$digit, $radix]) {
    var_dump(IntlChar::forDigit($digit, $radix), intl_get_error_code());
}
"#)
        .check(r#"array(4) {
  [0]=>
  int(18)
  [1]=>
  int(0)
  [2]=>
  int(0)
  [3]=>
  int(0)
}
array(4) {
  [0]=>
  int(1)
  [1]=>
  int(1)
  [2]=>
  int(0)
  [3]=>
  int(0)
}
string(12) "U_ZERO_ERROR"
string(0) ""
string(12) "U_ZERO_ERROR"
array(4) {
  [0]=>
  int(1)
  [1]=>
  int(1)
  [2]=>
  int(0)
  [3]=>
  int(0)
}
string(12) "U_ZERO_ERROR"
string(3) " ι"
string(12) "U_ZERO_ERROR"
array(4) {
  [0]=>
  int(1)
  [1]=>
  int(1)
  [2]=>
  int(0)
  [3]=>
  int(0)
}
string(12) "U_ZERO_ERROR"
string(2) "υ"
string(12) "U_ZERO_ERROR"
array(4) {
  [0]=>
  int(4)
  [1]=>
  int(0)
  [2]=>
  int(0)
  [3]=>
  int(0)
}
string(12) "U_ZERO_ERROR"
string(1) "a"
string(12) "U_ZERO_ERROR"
array(4) {
  [0]=>
  int(2)
  [1]=>
  int(0)
  [2]=>
  int(0)
  [3]=>
  int(0)
}
string(12) "U_ZERO_ERROR"
string(0) ""
string(12) "U_ZERO_ERROR"
array(4) {
  [0]=>
  int(2)
  [1]=>
  int(0)
  [2]=>
  int(0)
  [3]=>
  int(0)
}
string(12) "U_ZERO_ERROR"
string(0) ""
string(12) "U_ZERO_ERROR"
array(4) {
  [0]=>
  int(17)
  [1]=>
  int(0)
  [2]=>
  int(0)
  [3]=>
  int(0)
}
string(12) "U_ZERO_ERROR"
string(0) ""
string(12) "U_ZERO_ERROR"
NULL
string(69) "IntlChar::charAge(): Codepoint out of range: U_ILLEGAL_ARGUMENT_ERROR"
NULL
string(80) "IntlChar::getFC_NFKC_Closure(): Codepoint out of range: U_ILLEGAL_ARGUMENT_ERROR"
int(0)
int(-1)
int(0)
int(1)
int(0)
int(22)
int(0)
int(353)
int(0)
int(214)
int(0)
int(-1)
int(0)
int(-1)
int(0)
int(353)
int(122)
int(0)
int(57)
int(0)
int(57)
int(0)
int(0)
int(0)
int(0)
int(0)
int(0)
int(0)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn intlchar_numeric() {
    super::Case::new("intl/intlchar_numeric.php", r#"<?php
foreach (["9", "９", "٥", "⅓", "兆", "²", "Z", "ｚ", 0xD800, 0x10FFFF, 0x11DE0, -1] as $cp) {
    var_dump(IntlChar::getNumericValue($cp), IntlChar::getBlockCode($cp), IntlChar::charDigitValue($cp));
    foreach ([2, 10, 36, 37, 266, -246] as $radix) {
        var_dump(IntlChar::digit($cp, $radix), intl_get_error_message());
    }
}
"#)
        .check(r#"float(9)
int(1)
int(9)
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
int(9)
string(12) "U_ZERO_ERROR"
int(9)
string(12) "U_ZERO_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
int(9)
string(12) "U_ZERO_ERROR"
int(9)
string(12) "U_ZERO_ERROR"
float(9)
int(87)
int(9)
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
int(9)
string(12) "U_ZERO_ERROR"
int(9)
string(12) "U_ZERO_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
int(9)
string(12) "U_ZERO_ERROR"
int(9)
string(12) "U_ZERO_ERROR"
float(5)
int(12)
int(5)
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
int(5)
string(12) "U_ZERO_ERROR"
int(5)
string(12) "U_ZERO_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
int(5)
string(12) "U_ZERO_ERROR"
int(5)
string(12) "U_ZERO_ERROR"
float(0.3333333333333333)
int(45)
int(-1)
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
float(1000000000000)
int(71)
int(-1)
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
float(2)
int(2)
int(-1)
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
float(-123456789)
int(1)
int(-1)
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
int(35)
string(12) "U_ZERO_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
float(-123456789)
int(87)
int(-1)
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
int(35)
string(12) "U_ZERO_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
float(-123456789)
int(75)
int(-1)
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
float(-123456789)
int(110)
int(-1)
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
float(0)
int(346)
int(0)
int(0)
string(12) "U_ZERO_ERROR"
int(0)
string(12) "U_ZERO_ERROR"
int(0)
string(12) "U_ZERO_ERROR"
bool(false)
string(58) "IntlChar::digit(): Invalid digit: U_ILLEGAL_ARGUMENT_ERROR"
int(0)
string(12) "U_ZERO_ERROR"
int(0)
string(12) "U_ZERO_ERROR"
NULL
NULL
NULL
NULL
string(67) "IntlChar::digit(): Codepoint out of range: U_ILLEGAL_ARGUMENT_ERROR"
NULL
string(67) "IntlChar::digit(): Codepoint out of range: U_ILLEGAL_ARGUMENT_ERROR"
NULL
string(67) "IntlChar::digit(): Codepoint out of range: U_ILLEGAL_ARGUMENT_ERROR"
NULL
string(67) "IntlChar::digit(): Codepoint out of range: U_ILLEGAL_ARGUMENT_ERROR"
NULL
string(67) "IntlChar::digit(): Codepoint out of range: U_ILLEGAL_ARGUMENT_ERROR"
NULL
string(67) "IntlChar::digit(): Codepoint out of range: U_ILLEGAL_ARGUMENT_ERROR"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn intlchar_properties() {
    super::Case::new(
        "intl/intlchar_properties.php",
        r#"<?php
foreach (["\u{0345}", "\u{00A0}", "\u{0085}", "\u{2028}", "\u{202F}", "\u{FF21}",
          "\u{2215}", "(", "İ", "I", "ǅ", "\u{1C89}", 0xD800, 0xE000, 0x10FFFF] as $cp) {
    foreach (['charType', 'charDirection', 'isUAlphabetic', 'isalpha', 'isUWhiteSpace',
              'isWhitespace', 'isJavaSpaceChar', 'isIDPart', 'isJavaIDPart',
              'isgraph', 'isprint', 'isxdigit', 'charMirror', 'getBidiPairedBracket',
              'tolower', 'toupper', 'totitle', 'foldCase'] as $method) {
        var_dump(IntlChar::$method($cp));
    }
    var_dump(IntlChar::foldCase($cp, IntlChar::FOLD_CASE_EXCLUDE_SPECIAL_I));
}
"#,
    )
    .check(
        r#"int(6)
int(17)
bool(true)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
string(2) "ͅ"
string(2) "ͅ"
string(2) "ͅ"
string(2) "Ι"
string(2) "Ι"
string(2) "ι"
string(2) "ι"
int(12)
int(6)
bool(false)
bool(false)
bool(true)
bool(false)
bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
string(2) " "
string(2) " "
string(2) " "
string(2) " "
string(2) " "
string(2) " "
string(2) " "
int(15)
int(7)
bool(false)
bool(false)
bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
bool(false)
bool(false)
string(2) ""
string(2) ""
string(2) ""
string(2) ""
string(2) ""
string(2) ""
string(2) ""
int(13)
int(9)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
string(3) " "
string(3) " "
string(3) " "
string(3) " "
string(3) " "
string(3) " "
string(3) " "
int(12)
int(6)
bool(false)
bool(false)
bool(true)
bool(false)
bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
string(3) " "
string(3) " "
string(3) " "
string(3) " "
string(3) " "
string(3) " "
string(3) " "
int(1)
int(0)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
string(3) "Ａ"
string(3) "Ａ"
string(3) "ａ"
string(3) "Ａ"
string(3) "Ａ"
string(3) "ａ"
string(3) "ａ"
int(24)
int(10)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(false)
string(3) "⧵"
string(3) "∕"
string(3) "∕"
string(3) "∕"
string(3) "∕"
string(3) "∕"
string(3) "∕"
int(20)
int(10)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(false)
string(1) ")"
string(1) ")"
string(1) "("
string(1) "("
string(1) "("
string(1) "("
string(1) "("
int(1)
int(0)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
string(2) "İ"
string(2) "İ"
string(1) "i"
string(2) "İ"
string(2) "İ"
string(2) "İ"
string(1) "i"
int(1)
int(0)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
string(1) "I"
string(1) "I"
string(1) "i"
string(1) "I"
string(1) "I"
string(1) "i"
string(2) "ı"
int(3)
int(0)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
string(2) "ǅ"
string(2) "ǅ"
string(2) "ǆ"
string(2) "Ǆ"
string(2) "ǅ"
string(2) "ǆ"
string(2) "ǆ"
int(1)
int(0)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
string(3) "Ᲊ"
string(3) "Ᲊ"
string(3) "ᲊ"
string(3) "Ᲊ"
string(3) "Ᲊ"
string(3) "ᲊ"
string(3) "ᲊ"
int(18)
int(0)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
int(55296)
int(55296)
int(55296)
int(55296)
int(55296)
int(55296)
int(55296)
int(17)
int(0)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
bool(false)
int(57344)
int(57344)
int(57344)
int(57344)
int(57344)
int(57344)
int(57344)
int(0)
int(18)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
int(1114111)
int(1114111)
int(1114111)
int(1114111)
int(1114111)
int(1114111)
int(1114111)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn intlchar_property_aliases() {
    super::Case::new(
        "intl/intlchar_property_aliases.php",
        r#"<?php
foreach (["gc", "G-E_N\tERAL\v CATEGORY", "gc\0ignored", "gc\u{00A0}", "invalid", ""] as $alias) {
    var_dump(IntlChar::getPropertyEnum($alias), intl_get_error_code());
}
foreach ([0, 1, 2, 3, -1, 0x100000001] as $choice) {
    var_dump(IntlChar::getPropertyName(0x1005, $choice), intl_get_error_message());
    var_dump(IntlChar::getPropertyValueName(0x1002, 0, $choice), intl_get_error_message());
    var_dump(IntlChar::getPropertyValueName(0x2000, 62, $choice), intl_get_error_message());
}
foreach (["Ll", "LOWER-CASE LETTER", "Ll\0ignored", "Ll\u{00A0}", "garbage"] as $alias) {
    var_dump(IntlChar::getPropertyValueEnum(0x1005, $alias), intl_get_error_code());
}
"#,
    )
    .check(
        r#"int(4101)
int(0)
int(4101)
int(0)
int(4101)
int(0)
int(-1)
int(0)
int(-1)
int(0)
int(-1)
int(0)
string(2) "gc"
string(12) "U_ZERO_ERROR"
string(2) "NR"
string(12) "U_ZERO_ERROR"
string(1) "L"
string(12) "U_ZERO_ERROR"
string(16) "General_Category"
string(12) "U_ZERO_ERROR"
string(13) "Not_Reordered"
string(12) "U_ZERO_ERROR"
string(6) "Letter"
string(12) "U_ZERO_ERROR"
bool(false)
string(82) "IntlChar::getPropertyName(): Failed to get property name: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(87) "IntlChar::getPropertyValueName(): Failed to get property name: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(87) "IntlChar::getPropertyValueName(): Failed to get property name: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(82) "IntlChar::getPropertyName(): Failed to get property name: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(87) "IntlChar::getPropertyValueName(): Failed to get property name: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(87) "IntlChar::getPropertyValueName(): Failed to get property name: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(82) "IntlChar::getPropertyName(): Failed to get property name: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(87) "IntlChar::getPropertyValueName(): Failed to get property name: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(87) "IntlChar::getPropertyValueName(): Failed to get property name: U_ILLEGAL_ARGUMENT_ERROR"
string(16) "General_Category"
string(12) "U_ZERO_ERROR"
string(13) "Not_Reordered"
string(12) "U_ZERO_ERROR"
string(6) "Letter"
string(12) "U_ZERO_ERROR"
int(2)
int(0)
int(2)
int(0)
int(2)
int(0)
int(-1)
int(0)
int(-1)
int(0)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn intlchar_property_values() {
    super::Case::new("intl/intlchar_property_values.php", r#"<?php
foreach (["A", "α", "九", "\u{11DE0}", 0xD800, 0x10FFFF, -1] as $cp) {
    foreach ([0, 1, 31, 75, 76, 0x1001, 0x1005, 0x100A, 0x101A, 0x2000, 0x7000, 0x100000000, -1] as $id) {
        var_dump(IntlChar::hasBinaryProperty($cp, $id), IntlChar::getIntPropertyValue($cp, $id));
    }
}
"#)
        .check(r#"bool(true)
int(1)
bool(true)
int(1)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(1)
bool(false)
int(1)
bool(false)
int(25)
bool(false)
int(0)
bool(false)
int(2)
bool(false)
int(0)
bool(true)
int(1)
bool(false)
int(0)
bool(true)
int(1)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(8)
bool(false)
int(2)
bool(false)
int(14)
bool(false)
int(0)
bool(false)
int(4)
bool(false)
int(0)
bool(true)
int(1)
bool(false)
int(0)
bool(true)
int(1)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(71)
bool(false)
int(5)
bool(false)
int(17)
bool(false)
int(0)
bool(false)
int(32)
bool(false)
int(0)
bool(true)
int(1)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(346)
bool(false)
int(9)
bool(false)
int(211)
bool(false)
int(0)
bool(false)
int(512)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(75)
bool(false)
int(18)
bool(false)
int(103)
bool(false)
int(0)
bool(false)
int(262144)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(110)
bool(false)
int(0)
bool(false)
int(103)
bool(false)
int(0)
bool(false)
int(1)
bool(false)
int(0)
bool(false)
int(0)
bool(false)
int(0)
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn list_formatter_locales() {
    super::Case::new("intl/list_formatter_locales.php", r#"<?php
foreach (["he", "iw", "es", "tl", "gsw", "jgo", "dz", "ccp"] as $locale) {
    foreach ([IntlListFormatter::TYPE_AND, IntlListFormatter::TYPE_OR, IntlListFormatter::TYPE_UNITS] as $type) {
        $f = new IntlListFormatter($locale, $type);
        foreach ([["a", "b"], ["a", "iglesia"], ["one", "two", "three", "four"],
                  ["א", "בית"], ["a ו‑", "b ו‑"], ["a\x00b", "c"], ["a", "\xe2\x82"]] as $items) {
            var_dump($f->format($items), $f->getErrorMessage());
        }
    }
}

foreach (["ji", "JI_IL", "th_TH@d0=fullwidth", "th-TH-u-d0-fwidth"] as $locale) {
    foreach ([0, 1, 2] as $type) {
        foreach ([0, 1, 2] as $width) {
            $formatter = new IntlListFormatter($locale, $type, $width);
            var_dump($formatter->format(["a", "iglesia", "z"]));
        }
    }
}
"#)
        .check(b"string(6) \"a \xd7\x95-b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(12) \"a \xd7\x95-iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(23) \"one, two, three \xd7\x95-four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(11) \"\xd7\x90 \xd7\x95\xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(18) \"a \xd7\x95\xe2\x80\x91 \xd7\x95-b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(8) \"a\0b \xd7\x95-c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(8) \"a \xd7\x90\xd7\x95 b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(14) \"a \xd7\x90\xd7\x95 iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(25) \"one, two, three \xd7\x90\xd7\x95 four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(14) \"\xd7\x90 \xd7\x90\xd7\x95 \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(20) \"a \xd7\x95\xe2\x80\x91 \xd7\x90\xd7\x95 b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(10) \"a\0b \xd7\x90\xd7\x95 c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(4) \"a, b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(10) \"a, iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(21) \"one, two, three, four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(10) \"\xd7\x90, \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(16) \"a \xd7\x95\xe2\x80\x91, b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(6) \"a\0b, c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(6) \"a \xd7\x95-b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(12) \"a \xd7\x95-iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(23) \"one, two, three \xd7\x95-four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(11) \"\xd7\x90 \xd7\x95\xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(18) \"a \xd7\x95\xe2\x80\x91 \xd7\x95-b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(8) \"a\0b \xd7\x95-c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(8) \"a \xd7\x90\xd7\x95 b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(14) \"a \xd7\x90\xd7\x95 iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(25) \"one, two, three \xd7\x90\xd7\x95 four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(14) \"\xd7\x90 \xd7\x90\xd7\x95 \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(20) \"a \xd7\x95\xe2\x80\x91 \xd7\x90\xd7\x95 b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(10) \"a\0b \xd7\x90\xd7\x95 c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(4) \"a, b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(10) \"a, iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(21) \"one, two, three, four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(10) \"\xd7\x90, \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(16) \"a \xd7\x95\xe2\x80\x91, b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(6) \"a\0b, c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(5) \"a y b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(11) \"a e iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(22) \"one, two, three y four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(11) \"\xd7\x90 y \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(17) \"a \xd7\x95\xe2\x80\x91 y b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(7) \"a\0b y c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(5) \"a o b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(11) \"a o iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(22) \"one, two, three o four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(11) \"\xd7\x90 o \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(17) \"a \xd7\x95\xe2\x80\x91 o b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(7) \"a\0b o c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(5) \"a y b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(11) \"a e iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(22) \"one, two, three y four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(11) \"\xd7\x90 y \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(17) \"a \xd7\x95\xe2\x80\x91 y b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(7) \"a\0b y c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(6) \"a at b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(12) \"a at iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(24) \"one, two, three, at four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(12) \"\xd7\x90 at \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(18) \"a \xd7\x95\xe2\x80\x91 at b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(8) \"a\0b at c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(5) \"a o b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(11) \"a o iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(23) \"one, two, three, o four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(11) \"\xd7\x90 o \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(17) \"a \xd7\x95\xe2\x80\x91 o b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(7) \"a\0b o c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(4) \"a, b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(10) \"a, iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(21) \"one, two, three, four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(10) \"\xd7\x90, \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(16) \"a \xd7\x95\xe2\x80\x91, b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(6) \"a\0b, c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(7) \"a und b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(13) \"a und iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(24) \"one, two, three und four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(13) \"\xd7\x90 und \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(19) \"a \xd7\x95\xe2\x80\x91 und b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(9) \"a\0b und c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(6) \"a or b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(12) \"a or iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(24) \"one, two, three, or four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(12) \"\xd7\x90 or \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(18) \"a \xd7\x95\xe2\x80\x91 or b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(8) \"a\0b or c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(7) \"a und b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(13) \"a und iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(24) \"one, two, three und four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(13) \"\xd7\x90 und \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(19) \"a \xd7\x95\xe2\x80\x91 und b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(9) \"a\0b und c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(8) \"a p\xc9\x94p b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(14) \"a p\xc9\x94p iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(53) \"one, \xc5\x8b\xcc\x81g\xc9\x9b two, \xc5\x8b\xcc\x81g\xc9\x9b three, \xe1\xb8\xbfb\xc9\x9bn \xc5\x8b\xcc\x81g\xc9\x9b four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(14) \"\xd7\x90 p\xc9\x94p \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(20) \"a \xd7\x95\xe2\x80\x91 p\xc9\x94p b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(10) \"a\0b p\xc9\x94p c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(6) \"a or b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(12) \"a or iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(24) \"one, two, three, or four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(12) \"\xd7\x90 or \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(18) \"a \xd7\x95\xe2\x80\x91 or b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(8) \"a\0b or c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(8) \"a p\xc9\x94p b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(14) \"a p\xc9\x94p iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(53) \"one, \xc5\x8b\xcc\x81g\xc9\x9b two, \xc5\x8b\xcc\x81g\xc9\x9b three, \xe1\xb8\xbfb\xc9\x9bn \xc5\x8b\xcc\x81g\xc9\x9b four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(14) \"\xd7\x90 p\xc9\x94p \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(20) \"a \xd7\x95\xe2\x80\x91 p\xc9\x94p b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(10) \"a\0b p\xc9\x94p c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(13) \"a \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(19) \"a \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(48) \"one \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b two \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b three \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(19) \"\xd7\x90 \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(25) \"a \xd7\x95\xe2\x80\x91 \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(15) \"a\0b \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(6) \"a or b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(12) \"a or iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(24) \"one, two, three, or four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(12) \"\xd7\x90 or \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(18) \"a \xd7\x95\xe2\x80\x91 or b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(8) \"a\0b or c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(13) \"a \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(19) \"a \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(48) \"one \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b two \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b three \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(19) \"\xd7\x90 \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(25) \"a \xd7\x95\xe2\x80\x91 \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(15) \"a\0b \xe0\xbd\x91\xe0\xbd\x84\xe0\xbc\x8b c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(16) \"a \xf0\x91\x84\x83\xf0\x91\x84\xb3\xf0\x91\x84\x83 b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(22) \"a \xf0\x91\x84\x83\xf0\x91\x84\xb3\xf0\x91\x84\x83 iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(33) \"one, two, three \xf0\x91\x84\x83\xf0\x91\x84\xb3\xf0\x91\x84\x83 four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(22) \"\xd7\x90 \xf0\x91\x84\x83\xf0\x91\x84\xb3\xf0\x91\x84\x83 \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(28) \"a \xd7\x95\xe2\x80\x91 \xf0\x91\x84\x83\xf0\x91\x84\xb3\xf0\x91\x84\x83 b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(18) \"a\0b \xf0\x91\x84\x83\xf0\x91\x84\xb3\xf0\x91\x84\x83 c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(6) \"a or b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(12) \"a or iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(24) \"one, two, three, or four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(12) \"\xd7\x90 or \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(18) \"a \xd7\x95\xe2\x80\x91 or b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(8) \"a\0b or c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(4) \"a, b\"\nstring(12) \"U_ZERO_ERROR\"\nstring(10) \"a, iglesia\"\nstring(12) \"U_ZERO_ERROR\"\nstring(21) \"one, two, three, four\"\nstring(12) \"U_ZERO_ERROR\"\nstring(10) \"\xd7\x90, \xd7\x91\xd7\x99\xd7\xaa\"\nstring(12) \"U_ZERO_ERROR\"\nstring(16) \"a \xd7\x95\xe2\x80\x91, b \xd7\x95\xe2\x80\x91\"\nstring(12) \"U_ZERO_ERROR\"\nstring(6) \"a\0b, c\"\nstring(12) \"U_ZERO_ERROR\"\nbool(false)\nstring(85) \"IntlListFormatter::format(): Failed to convert string to UTF-16: U_INVALID_CHAR_FOUND\"\nstring(17) \"a, iglesia, and z\"\nstring(15) \"a, iglesia, & z\"\nstring(13) \"a, iglesia, z\"\nstring(16) \"a, iglesia, or z\"\nstring(16) \"a, iglesia, or z\"\nstring(16) \"a, iglesia, or z\"\nstring(13) \"a, iglesia, z\"\nstring(13) \"a, iglesia, z\"\nstring(11) \"a iglesia z\"\nstring(17) \"a, iglesia, and z\"\nstring(15) \"a, iglesia, & z\"\nstring(13) \"a, iglesia, z\"\nstring(16) \"a, iglesia, or z\"\nstring(16) \"a, iglesia, or z\"\nstring(16) \"a, iglesia, or z\"\nstring(13) \"a, iglesia, z\"\nstring(13) \"a, iglesia, z\"\nstring(11) \"a iglesia z\"\nstring(20) \"a iglesia \xe0\xb9\x81\xe0\xb8\xa5\xe0\xb8\xb0z\"\nstring(20) \"a iglesia \xe0\xb9\x81\xe0\xb8\xa5\xe0\xb8\xb0z\"\nstring(20) \"a iglesia \xe0\xb9\x81\xe0\xb8\xa5\xe0\xb8\xb0z\"\nstring(25) \"a, iglesia \xe0\xb8\xab\xe0\xb8\xa3\xe0\xb8\xb7\xe0\xb8\xad z\"\nstring(25) \"a, iglesia \xe0\xb8\xab\xe0\xb8\xa3\xe0\xb8\xb7\xe0\xb8\xad z\"\nstring(25) \"a, iglesia \xe0\xb8\xab\xe0\xb8\xa3\xe0\xb8\xb7\xe0\xb8\xad z\"\nstring(21) \"a iglesia \xe0\xb9\x81\xe0\xb8\xa5\xe0\xb8\xb0 z\"\nstring(21) \"a iglesia \xe0\xb9\x81\xe0\xb8\xa5\xe0\xb8\xb0 z\"\nstring(11) \"a iglesia z\"\nstring(20) \"a iglesia \xe0\xb9\x81\xe0\xb8\xa5\xe0\xb8\xb0z\"\nstring(20) \"a iglesia \xe0\xb9\x81\xe0\xb8\xa5\xe0\xb8\xb0z\"\nstring(20) \"a iglesia \xe0\xb9\x81\xe0\xb8\xa5\xe0\xb8\xb0z\"\nstring(25) \"a, iglesia \xe0\xb8\xab\xe0\xb8\xa3\xe0\xb8\xb7\xe0\xb8\xad z\"\nstring(25) \"a, iglesia \xe0\xb8\xab\xe0\xb8\xa3\xe0\xb8\xb7\xe0\xb8\xad z\"\nstring(25) \"a, iglesia \xe0\xb8\xab\xe0\xb8\xa3\xe0\xb8\xb7\xe0\xb8\xad z\"\nstring(21) \"a iglesia \xe0\xb9\x81\xe0\xb8\xa5\xe0\xb8\xb0 z\"\nstring(21) \"a iglesia \xe0\xb9\x81\xe0\xb8\xa5\xe0\xb8\xb0 z\"\nstring(11) \"a iglesia z\"\n", 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn locale_default_state() {
    super::Case::new(
        "intl/locale_default_state.php",
        r#"<?php
function showLocaleState() {
    var_dump(Locale::getDefault(), ini_get("intl.default_locale"),
             (new IntlListFormatter("la"))->format(["a", "b", "c"]));
}
showLocaleState();
var_dump(Locale::setDefault("de-DE"));
showLocaleState();
var_dump(Locale::setDefault(""));
showLocaleState();
var_dump(ini_set("intl.default_locale", "ar"));
showLocaleState();
ini_restore("intl.default_locale");
showLocaleState();
"#,
    )
    .check(
        r#"string(5) "en_US"
string(0) ""
string(11) "a, b, and c"
bool(true)
string(5) "de-DE"
string(5) "de-DE"
string(11) "a, b, and c"
bool(true)
string(5) "en_US"
string(5) "en_US"
string(11) "a, b, and c"
string(5) "en_US"
string(2) "ar"
string(2) "ar"
string(11) "a, b, and c"
string(5) "en_US"
string(0) ""
string(11) "a, b, and c"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn locale_direction() {
    super::Case::new("intl/locale_direction.php", r#"<?php
foreach (["en-US", "he", "iw", "ar-Latn", "en-Arab", "en-Gara", "en-Rohg",
          "pa-PK", "pa-IN", "und-IL", "und-US", "ar-Latn0", "omy", "omy-Latn", "wlo", "wlo-Arab", "not-a-locale"] as $locale) {
    var_dump(Locale::isRightToLeft($locale));
}
"#)
        .check(r#"bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(false)
bool(false)
bool(true)
bool(false)
bool(false)
bool(true)
bool(false)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn locale_keywords() {
    super::Case::new("intl/locale_keywords.php", r#"<?php
foreach (["en", "en@", "en@currency=EUR;Collation=PHONEBOOK", "en@a=b;a=bad!",
          "en@ab cd=x", "en@a=bad!", "en@a=b;c=", "en@a=b;;", "en@1=x;000=y",
          "en-u-ca-gregory-nu-thai", "en_US-u-ca-gregory", "en-u-co-phonebk",
          "en@foo=" . str_repeat("x", 105)] as $locale) {
    var_dump(Locale::getKeywords($locale), intl_get_error_message());
}
"#)
        .check(r#"NULL
string(12) "U_ZERO_ERROR"
array(0) {
}
string(12) "U_ZERO_ERROR"
array(2) {
  ["collation"]=>
  string(9) "PHONEBOOK"
  ["currency"]=>
  string(3) "EUR"
}
string(12) "U_ZERO_ERROR"
array(1) {
  ["a"]=>
  string(1) "b"
}
string(12) "U_ZERO_ERROR"
bool(false)
string(114) "Locale::getKeywords(): Error encountered while getting the keyword value for the keyword: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(114) "Locale::getKeywords(): Error encountered while getting the keyword value for the keyword: U_ILLEGAL_ARGUMENT_ERROR"
NULL
string(12) "U_ZERO_ERROR"
NULL
string(12) "U_ZERO_ERROR"
array(2) {
  ["000"]=>
  string(1) "y"
  [1]=>
  string(1) "x"
}
string(12) "U_ZERO_ERROR"
array(2) {
  ["calendar"]=>
  string(9) "gregorian"
  ["numbers"]=>
  string(4) "thai"
}
string(12) "U_ZERO_ERROR"
NULL
string(12) "U_ZERO_ERROR"
array(1) {
  ["collation"]=>
  string(9) "phonebook"
}
string(12) "U_ZERO_ERROR"
array(1) {
  ["foo"]=>
  string(105) "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
}
string(12) "U_ZERO_ERROR"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn locale_language_tags() {
    super::Case::new(
        "intl/locale_language_tags.php",
        r#"<?php
foreach ([
    'de-DE-u-co-phonebk-ca-gregory',
    'en-US-u-nu-latn-ca-islamicc-tz-usnyc',
    'en-US-u-ca-gregory-ca-buddhist',
    'en-US-u-foo-bar-foo',
    'en-US-u-kn-true',
    'en-US-u-va-posix',
    'en-abcde-u-va-posix',
    'en-US-u-ca-',
    'en-US-t-en-GB-h0-hybrid-x-private',
    'en-US-abcde-abcde-u-ca',
    'en-x-LVARIANT-foo',
    'en-x-lvariantfoo-foo',
    'i-default',
    'zh-min-u-ca-chinese',
    'zh-cmn-Hant-TW-u-nu-hanidec',
    'ja-Latn-hepburn-heploc-u-ca-japanese',
    'en-US-a-aa-a-bb-x-private',
    'und-u-ca-hebrew',
] as $tag) {
    var_dump(Locale::canonicalize($tag), Locale::getKeywords($tag), intl_get_error_code());
}
"#,
    )
    .check(
        r#"string(44) "de_DE@calendar=gregorian;collation=phonebook"
array(2) {
  ["calendar"]=>
  string(9) "gregorian"
  ["collation"]=>
  string(9) "phonebook"
}
int(0)
string(67) "en_US@calendar=islamic-civil;numbers=latn;timezone=America/New_York"
array(3) {
  ["calendar"]=>
  string(13) "islamic-civil"
  ["numbers"]=>
  string(4) "latn"
  ["timezone"]=>
  string(16) "America/New_York"
}
int(0)
string(24) "en_US@calendar=gregorian"
array(1) {
  ["calendar"]=>
  string(9) "gregorian"
}
int(0)
string(23) "en_US@attribute=bar-foo"
array(1) {
  ["attribute"]=>
  string(7) "bar-foo"
}
int(0)
string(20) "en_US@colnumeric=yes"
array(1) {
  ["colnumeric"]=>
  string(3) "yes"
}
int(0)
string(11) "en_US_POSIX"
NULL
int(0)
string(18) "en__ABCDE@va=posix"
array(1) {
  ["va"]=>
  string(5) "posix"
}
int(0)
string(18) "en_US@calendar=yes"
array(1) {
  ["calendar"]=>
  string(3) "yes"
}
int(0)
string(33) "en_US@t=en-gb-h0-hybrid;x=private"
array(2) {
  ["t"]=>
  string(15) "en-gb-h0-hybrid"
  ["x"]=>
  string(7) "private"
}
int(0)
string(11) "en_US_ABCDE"
NULL
int(0)
string(17) "en@x=lvariant-foo"
array(1) {
  ["x"]=>
  string(12) "lvariant-foo"
}
int(0)
string(7) "en__FOO"
NULL
int(0)
string(14) "en@x=i-default"
array(1) {
  ["x"]=>
  string(9) "i-default"
}
int(0)
string(25) "nan@x=zh-min-u-ca-chinese"
array(1) {
  ["x"]=>
  string(19) "zh-min-u-ca-chinese"
}
int(0)
string(27) "cmn_Hant_TW@numbers=hanidec"
array(1) {
  ["numbers"]=>
  string(7) "hanidec"
}
int(0)
string(34) "ja_Latn__ALALC97@calendar=japanese"
array(1) {
  ["calendar"]=>
  string(8) "japanese"
}
int(0)
string(10) "en_US@a=aa"
array(1) {
  ["a"]=>
  string(2) "aa"
}
int(0)
string(16) "@calendar=hebrew"
array(1) {
  ["calendar"]=>
  string(6) "hebrew"
}
int(0)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn locale_likely_subtags() {
    super::Case::new("intl/locale_likely_subtags.php", r#"<?php
foreach (["und", "und-Arab", "und-Zzzz-ZZ", "und-Latn-AZ", "und-GB", "iw",
          "cmn-Hant-TW", "cmn-CN", "sh-Zzzz-ZZ", "sr-CS", "en-XXX", "en_US_POSIX",
          "en-US-u-ca-hebrew", "x-example", "omy", "wlo", "en@a="] as $locale) {
    var_dump(Locale::addLikelySubtags($locale), intl_get_error_code(),
             Locale::minimizeSubtags($locale), intl_get_error_code(), Locale::isRightToLeft($locale));
}
"#)
        .check(r#"string(10) "en_Latn_US"
int(0)
string(2) "en"
int(0)
bool(false)
string(10) "ar_Arab_EG"
int(0)
string(2) "ar"
int(0)
bool(true)
string(10) "en_Latn_US"
int(0)
string(2) "en"
int(0)
bool(false)
string(10) "az_Latn_AZ"
int(0)
string(2) "az"
int(0)
bool(false)
string(10) "en_Latn_GB"
int(0)
string(5) "en_GB"
int(0)
bool(false)
string(10) "he_Hebr_IL"
int(0)
string(2) "iw"
int(0)
bool(true)
string(10) "zh_Hant_TW"
int(0)
string(6) "cmn_TW"
int(0)
bool(false)
string(10) "zh_Hans_CN"
int(0)
string(3) "cmn"
int(0)
bool(false)
string(10) "sh_Zzzz_ZZ"
int(0)
string(10) "sh_Zzzz_ZZ"
int(0)
bool(false)
string(10) "sr_Cyrl_RS"
int(0)
string(5) "sr_CS"
int(0)
bool(false)
string(11) "en_Latn_XXX"
int(0)
string(6) "en_XXX"
int(0)
bool(false)
string(16) "en_Latn_US_POSIX"
int(0)
string(9) "en__POSIX"
int(0)
bool(false)
string(26) "en_Latn_US@calendar=hebrew"
int(0)
string(18) "en@calendar=hebrew"
int(0)
bool(false)
string(20) "en_Latn_US@x=example"
int(0)
string(12) "en@x=example"
int(0)
bool(false)
string(11) "omy_Arab_MY"
int(0)
string(3) "omy"
int(0)
bool(true)
string(11) "wlo_Latn_ID"
int(0)
string(3) "wlo"
int(0)
bool(false)
bool(false)
int(3)
bool(false)
int(3)
bool(false)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn locale_normalization() {
    super::Case::new(
        "intl/locale_normalization.php",
        r#"<?php
foreach (["en-latn-GBR.utf8", "en-US-u-ca-gregory-nu-thai", "de_DE.utf8@euro",
          "zh-min-nan", "hy__AREVMDA", "en@b=X;a=Y;b=Z", "en@a=b;c=",
          "en@a=bad!", "und-Latn", "en__POSIX@alpha-beta"] as $locale) {
    var_dump(Locale::canonicalize($locale), intl_get_error_message());
}
"#,
    )
    .check(
        r#"string(10) "en_Latn_GB"
string(12) "U_ZERO_ERROR"
string(37) "en_US@calendar=gregorian;numbers=thai"
string(12) "U_ZERO_ERROR"
string(10) "de_DE_EURO"
string(12) "U_ZERO_ERROR"
string(3) "nan"
string(12) "U_ZERO_ERROR"
string(3) "hyw"
string(12) "U_ZERO_ERROR"
string(10) "en@a=Y;b=X"
string(12) "U_ZERO_ERROR"
NULL
string(71) "Locale::canonicalize(): unable to get locale canonicalize: U_ZERO_ERROR"
string(9) "en@a=bad!"
string(12) "U_ZERO_ERROR"
string(5) "_Latn"
string(12) "U_ZERO_ERROR"
string(21) "en__POSIX__ALPHA_BETA"
string(12) "U_ZERO_ERROR"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn locale_primary_language() {
    super::Case::new("intl/locale_primary_language.php", r#"<?php
foreach (["en_US", "eng_US", "deu", "fil", "iw", "und_Latn", "und.US", "root", "ROOT_US",
          "i-klingon", "x-example", "X_example", "en\0US", "\0en", "abcdefghijk", "abcdefghijkl"] as $locale) {
    try {
        var_dump(Locale::getPrimaryLanguage($locale), intl_get_error_code());
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
    try {
        new IntlListFormatter($locale);
        echo "accepted\n";
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
"#)
        .check(r#"string(2) "en"
int(0)
accepted
string(2) "en"
int(0)
accepted
string(2) "de"
int(0)
accepted
string(3) "fil"
int(0)
accepted
string(2) "iw"
int(0)
accepted
string(0) ""
int(0)
IntlListFormatter::__construct(): Argument #1 ($locale) "und_Latn" is invalid
string(3) "und"
int(0)
accepted
string(0) ""
int(0)
IntlListFormatter::__construct(): Argument #1 ($locale) "root" is invalid
string(4) "root"
int(0)
IntlListFormatter::__construct(): Argument #1 ($locale) "ROOT_US" is invalid
string(9) "i-klingon"
int(0)
IntlListFormatter::__construct(): Argument #1 ($locale) "i-klingon" is invalid
string(9) "x-example"
int(0)
IntlListFormatter::__construct(): Argument #1 ($locale) "x-example" is invalid
string(9) "x-example"
int(0)
IntlListFormatter::__construct(): Argument #1 ($locale) "X_example" is invalid
Locale::getPrimaryLanguage(): Argument #1 ($locale) must not contain any null bytes
accepted
Locale::getPrimaryLanguage(): Argument #1 ($locale) must not contain any null bytes
IntlListFormatter::__construct(): Argument #1 ($locale) "" is invalid
string(11) "abcdefghijk"
int(0)
IntlListFormatter::__construct(): Argument #1 ($locale) "abcdefghijk" is invalid
NULL
int(0)
IntlListFormatter::__construct(): Argument #1 ($locale) "abcdefghijkl" is invalid
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn locale_script_region() {
    super::Case::new(
        "intl/locale_script_region.php",
        r#"<?php
foreach (["zh_hant_twn", "en-Latn-USA", "sr-Cyrl-SRB", "es-419", "und-Latn-GBR",
          "root", "root-Latn-DEU", "i-klingon", "x-example-Latn-GBR", "en-AB12_US",
          "en-Latn-XY", "en-Hant-XYZ", "en_US.UTF-8", "en-AB-é"] as $locale) {
    var_dump(Locale::getScript($locale), Locale::getRegion($locale), Locale::parseLocale($locale));
}
var_dump(Locale::getScript("root-ABABé@BBBé"), Locale::getRegion("root-ABABé@BBBé"));
"#,
    )
    .check(
        r#"string(4) "Hant"
string(2) "TW"
array(3) {
  ["language"]=>
  string(2) "zh"
  ["script"]=>
  string(4) "Hant"
  ["region"]=>
  string(2) "TW"
}
string(4) "Latn"
string(2) "US"
array(3) {
  ["language"]=>
  string(2) "en"
  ["script"]=>
  string(4) "Latn"
  ["region"]=>
  string(2) "US"
}
string(4) "Cyrl"
string(2) "RS"
array(3) {
  ["language"]=>
  string(2) "sr"
  ["script"]=>
  string(4) "Cyrl"
  ["region"]=>
  string(2) "RS"
}
string(0) ""
string(3) "419"
array(2) {
  ["language"]=>
  string(2) "es"
  ["region"]=>
  string(3) "419"
}
string(4) "Latn"
string(2) "GB"
array(2) {
  ["script"]=>
  string(4) "Latn"
  ["region"]=>
  string(2) "GB"
}
string(0) ""
string(0) ""
array(0) {
}
string(4) "Latn"
string(2) "DE"
array(3) {
  ["language"]=>
  string(4) "root"
  ["script"]=>
  string(4) "Latn"
  ["region"]=>
  string(2) "DE"
}
NULL
NULL
array(1) {
  ["grandfathered"]=>
  string(9) "i-klingon"
}
string(4) "Latn"
string(2) "GB"
array(3) {
  ["private0"]=>
  string(7) "example"
  ["private1"]=>
  string(4) "Latn"
  ["private2"]=>
  string(3) "GBR"
}
string(0) ""
string(0) ""
array(3) {
  ["language"]=>
  string(2) "en"
  ["variant0"]=>
  string(4) "AB12"
  ["variant1"]=>
  string(2) "US"
}
string(4) "Latn"
string(2) "XY"
array(3) {
  ["language"]=>
  string(2) "en"
  ["script"]=>
  string(4) "Latn"
  ["region"]=>
  string(2) "XY"
}
string(4) "Hant"
string(3) "XYZ"
array(3) {
  ["language"]=>
  string(2) "en"
  ["script"]=>
  string(4) "Hant"
  ["region"]=>
  string(3) "XYZ"
}
string(0) ""
string(2) "US"
array(2) {
  ["language"]=>
  string(2) "en"
  ["region"]=>
  string(2) "US"
}
string(0) ""
string(2) "AB"
array(3) {
  ["language"]=>
  string(2) "en"
  ["region"]=>
  string(2) "AB"
  ["variant0"]=>
  string(2) "é"
}
string(4) "Abab"
string(0) ""
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn locale_variants() {
    super::Case::new("intl/locale_variants.php", r#"<?php
foreach (["en_US_POSIX", "en-Latn-US-posix-revised", "sl-rozaj-biske-1994",
          "de__1901", "en-US-u-va-posix", "en-US-POSIX-u-ca-gregory-va-posix",
          "en-US-x-private", "en_US_-u-va-posix", "en_US_POSIX__REVISED", "en_US_POSIX-", "i-klingon"] as $locale) {
    var_dump(Locale::getAllVariants($locale), Locale::parseLocale($locale));
}
"#)
        .check(r#"array(1) {
  [0]=>
  string(5) "POSIX"
}
array(3) {
  ["language"]=>
  string(2) "en"
  ["region"]=>
  string(2) "US"
  ["variant0"]=>
  string(5) "POSIX"
}
array(2) {
  [0]=>
  string(5) "POSIX"
  [1]=>
  string(7) "REVISED"
}
array(5) {
  ["language"]=>
  string(2) "en"
  ["script"]=>
  string(4) "Latn"
  ["region"]=>
  string(2) "US"
  ["variant0"]=>
  string(5) "POSIX"
  ["variant1"]=>
  string(7) "REVISED"
}
array(3) {
  [0]=>
  string(5) "ROZAJ"
  [1]=>
  string(5) "BISKE"
  [2]=>
  string(4) "1994"
}
array(4) {
  ["language"]=>
  string(2) "sl"
  ["variant0"]=>
  string(5) "ROZAJ"
  ["variant1"]=>
  string(5) "BISKE"
  ["variant2"]=>
  string(4) "1994"
}
array(1) {
  [0]=>
  string(4) "1901"
}
array(2) {
  ["language"]=>
  string(2) "de"
  ["variant0"]=>
  string(4) "1901"
}
array(1) {
  [0]=>
  string(5) "POSIX"
}
array(2) {
  ["language"]=>
  string(2) "en"
  ["region"]=>
  string(2) "US"
}
array(2) {
  [0]=>
  string(5) "POSIX"
  [1]=>
  string(5) "POSIX"
}
array(3) {
  ["language"]=>
  string(2) "en"
  ["region"]=>
  string(2) "US"
  ["variant0"]=>
  string(5) "POSIX"
}
array(0) {
}
array(3) {
  ["language"]=>
  string(2) "en"
  ["region"]=>
  string(2) "US"
  ["private0"]=>
  string(7) "private"
}
array(0) {
}
array(2) {
  ["language"]=>
  string(2) "en"
  ["region"]=>
  string(2) "US"
}
array(2) {
  [0]=>
  string(5) "POSIX"
  [1]=>
  string(7) "REVISED"
}
array(4) {
  ["language"]=>
  string(2) "en"
  ["region"]=>
  string(2) "US"
  ["variant0"]=>
  string(5) "POSIX"
  ["variant1"]=>
  string(7) "REVISED"
}
array(1) {
  [0]=>
  string(5) "POSIX"
}
array(3) {
  ["language"]=>
  string(2) "en"
  ["region"]=>
  string(2) "US"
  ["variant0"]=>
  string(5) "POSIX"
}
array(0) {
}
array(1) {
  ["grandfathered"]=>
  string(9) "i-klingon"
}
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn localized_gmt_offsets() {
    super::Case::new("intl/localized_gmt_offsets.php", r#"<?php
// requires: intl
foreach (['GMT', 'GMT+03:00', 'GMT-03:30', 'GMT-00:00:01'] as $id) {
    $zone = IntlTimeZone::createTimeZone($id);
    foreach (['pt_PT', 'bn_IN', 'ar_EG', 'en-u-nu-arab', 'en@numbers=hanidec', 'en@numbers=bogus'] as $locale) {
        echo $zone->getDisplayName(false, IntlTimeZone::DISPLAY_SHORT_GMT, $locale), '|',
            $zone->getDisplayName(false, IntlTimeZone::DISPLAY_LONG_GMT, $locale), "\n";
    }
}
foreach (['+03:00', '-03:30', '+00:00'] as $offset) {
    $date = new DateTimeImmutable('2024-01-01 00:00:00' . $offset);
    $pattern = "'GMT+03:00' O OOOO zzzz XXX";
    echo IntlDateFormatter::formatObject($date, $pattern, 'pt_PT'), "\n";
    $formatter = new IntlDateFormatter('pt_PT', IntlDateFormatter::FULL, IntlDateFormatter::FULL,
        $date->getTimezone(), IntlDateFormatter::GREGORIAN, $pattern);
    echo $formatter->format($date), "\n";
}
"#)
        .check(r#"+0000|+00:00 GMT
+0000|GMT +00:00
+0000|غرينتش+٠٠:٠٠
+0000|GMT+٠٠:٠٠
+0000|GMT+〇〇:〇〇
|
+0300|+03:00 GMT
+0300|GMT +03:00
+0300|غرينتش+٠٣:٠٠
+0300|GMT+٠٣:٠٠
+0300|GMT+〇三:〇〇
|
-0330|-03:30 GMT
-0330|GMT -03:30
-0330|غرينتش-٠٣:٣٠
-0330|GMT-٠٣:٣٠
-0330|GMT-〇三:三〇
|
-000001|-00:00:01 GMT
-000001|GMT -00:00:01
-000001|غرينتش-٠٠:٠٠:٠١
-000001|GMT-٠٠:٠٠:٠١
-000001|GMT-〇〇:〇〇:〇一
|
GMT+03:00 +3 GMT +03:00 GMT +03:00 GMT +03:00
GMT+03:00 +3 GMT +03:00 GMT +03:00 GMT +03:00
GMT+03:00 -3:30 GMT -03:30 GMT -03:30 GMT -03:30
GMT+03:00 -3:30 GMT -03:30 GMT -03:30 GMT -03:30
GMT+03:00 +0 GMT +00:00 GMT Hora de Greenwich Z
GMT+03:00 +0 GMT +00:00 GMT Hora de Greenwich Z
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn resourcebundle_builtin_locales() {
    super::Case::new("intl/resourcebundle_builtin_locales.php", r#"<?php
foreach ([
    '', 'ICUDATA', 'ICUDATA-brkitr', 'ICUDATA-coll', 'ICUDATA-curr',
    'ICUDATA-lang', 'ICUDATA-rbnf', 'ICUDATA-region', 'ICUDATA-unit',
    'ICUDATA-zone', 'ICUDATA-default', 'ICUDATA-', 'ICUDATA-translit',
    "\0", "ICUDATA\0ignored",
] as $package) {
    foreach (['resourcebundle_locales', 'ResourceBundle::getLocales'] as $getLocales) {
        $locales = $getLocales($package);
        var_dump($locales === false ? false : [count($locales), hash('sha256', implode("\n", $locales))]);
        var_dump(intl_get_error_code());
    }
}
"#)
        .check(r#"array(2) {
  [0]=>
  int(906)
  [1]=>
  string(64) "0b303826f244f225c9ea89f92dcb999638f8e3c0b757157b9e2a4bf5f51cce88"
}
int(0)
array(2) {
  [0]=>
  int(906)
  [1]=>
  string(64) "0b303826f244f225c9ea89f92dcb999638f8e3c0b757157b9e2a4bf5f51cce88"
}
int(0)
array(2) {
  [0]=>
  int(906)
  [1]=>
  string(64) "0b303826f244f225c9ea89f92dcb999638f8e3c0b757157b9e2a4bf5f51cce88"
}
int(0)
array(2) {
  [0]=>
  int(906)
  [1]=>
  string(64) "0b303826f244f225c9ea89f92dcb999638f8e3c0b757157b9e2a4bf5f51cce88"
}
int(0)
array(2) {
  [0]=>
  int(14)
  [1]=>
  string(64) "f3c76042cc83528daa71334b339d0310b314f76cbff90c9ed83f62bcb3ef6d90"
}
int(0)
array(2) {
  [0]=>
  int(14)
  [1]=>
  string(64) "f3c76042cc83528daa71334b339d0310b314f76cbff90c9ed83f62bcb3ef6d90"
}
int(0)
array(2) {
  [0]=>
  int(146)
  [1]=>
  string(64) "8bf915144502842e5f862bc4b511c506695f7f73e046fa6c420be90d8c962f2a"
}
int(0)
array(2) {
  [0]=>
  int(146)
  [1]=>
  string(64) "8bf915144502842e5f862bc4b511c506695f7f73e046fa6c420be90d8c962f2a"
}
int(0)
array(2) {
  [0]=>
  int(561)
  [1]=>
  string(64) "e18722b59ae0834bc7c6a187f7e33390711a348e4ff0b4d1a63cc4ace801831f"
}
int(0)
array(2) {
  [0]=>
  int(561)
  [1]=>
  string(64) "e18722b59ae0834bc7c6a187f7e33390711a348e4ff0b4d1a63cc4ace801831f"
}
int(0)
array(2) {
  [0]=>
  int(486)
  [1]=>
  string(64) "84ee7ef58dee5ea6f74e0d3cedd1ca7010be1393139cce48547665ad02bcc9a1"
}
int(0)
array(2) {
  [0]=>
  int(486)
  [1]=>
  string(64) "84ee7ef58dee5ea6f74e0d3cedd1ca7010be1393139cce48547665ad02bcc9a1"
}
int(0)
array(2) {
  [0]=>
  int(112)
  [1]=>
  string(64) "1e7ed1059ac740dae092104dc517352914d993d915ac94fcae5f6d0bf07b69b2"
}
int(0)
array(2) {
  [0]=>
  int(112)
  [1]=>
  string(64) "1e7ed1059ac740dae092104dc517352914d993d915ac94fcae5f6d0bf07b69b2"
}
int(0)
array(2) {
  [0]=>
  int(488)
  [1]=>
  string(64) "de189936b678c613b2c43b0fb719f2005e5d89eda67147f1ac200770571ee5d5"
}
int(0)
array(2) {
  [0]=>
  int(488)
  [1]=>
  string(64) "de189936b678c613b2c43b0fb719f2005e5d89eda67147f1ac200770571ee5d5"
}
int(0)
array(2) {
  [0]=>
  int(479)
  [1]=>
  string(64) "623e068a40a1547b03461d9bfd327fa878301c39760194e12d81d6d750abcc5c"
}
int(0)
array(2) {
  [0]=>
  int(479)
  [1]=>
  string(64) "623e068a40a1547b03461d9bfd327fa878301c39760194e12d81d6d750abcc5c"
}
int(0)
array(2) {
  [0]=>
  int(493)
  [1]=>
  string(64) "927b77ea79e2fbf18e968f2570da88668cc574f963d200263d6847346c1ed79f"
}
int(0)
array(2) {
  [0]=>
  int(493)
  [1]=>
  string(64) "927b77ea79e2fbf18e968f2570da88668cc574f963d200263d6847346c1ed79f"
}
int(0)
bool(false)
int(2)
bool(false)
int(2)
array(2) {
  [0]=>
  int(906)
  [1]=>
  string(64) "0b303826f244f225c9ea89f92dcb999638f8e3c0b757157b9e2a4bf5f51cce88"
}
int(0)
array(2) {
  [0]=>
  int(906)
  [1]=>
  string(64) "0b303826f244f225c9ea89f92dcb999638f8e3c0b757157b9e2a4bf5f51cce88"
}
int(0)
bool(false)
int(2)
bool(false)
int(2)
bool(false)
int(2)
bool(false)
int(2)
array(2) {
  [0]=>
  int(906)
  [1]=>
  string(64) "0b303826f244f225c9ea89f92dcb999638f8e3c0b757157b9e2a4bf5f51cce88"
}
int(0)
array(2) {
  [0]=>
  int(906)
  [1]=>
  string(64) "0b303826f244f225c9ea89f92dcb999638f8e3c0b757157b9e2a4bf5f51cce88"
}
int(0)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn timezone_canonical_cache() {
    super::Case::new(
        "intl/timezone_canonical_cache.php",
        r#"<?php
// requires: intl
function showZoneIds($id) {
    $system = null;
    var_dump(IntlTimeZone::getCanonicalID($id, $system), $system,
        IntlTimeZone::getIanaID($id), IntlTimeZone::getWindowsID($id));
}
$id = 'America/Metlakatla';
showZoneIds("$id\0suffix");
IntlTimeZone::createTimeZone($id);
showZoneIds("$id\0suffix");
showZoneIds("US/Pacific\0suffix");
showZoneIds("US/Pacific\0" . str_repeat('x', 118));
var_dump(IntlTimeZone::createTimeZone("US/Pacific\0suffix")->getID());
try {
    IntlCalendar::createInstance("US/Pacific\0suffix");
} catch (IntlException $error) {
    echo $error->getMessage(), "\n";
}
showZoneIds('US:Pacific');
showZoneIds('Europe:London');
var_dump(IntlTimeZone::createTimeZone('US:Pacific')->getID());
"#,
    )
    .check(
        r#"bool(false)
NULL
bool(false)
bool(false)
string(18) "America/Metlakatla"
bool(true)
string(18) "America/Metlakatla"
string(21) "Alaskan Standard Time"
string(19) "America/Los_Angeles"
bool(true)
string(19) "America/Los_Angeles"
string(21) "Pacific Standard Time"
bool(false)
NULL
bool(false)
bool(false)
string(11) "Etc/Unknown"
IntlCalendar::createInstance(): No such time zone: "US/Pacific"
string(19) "America/Los_Angeles"
bool(true)
string(19) "America/Los_Angeles"
string(21) "Pacific Standard Time"
bool(false)
NULL
bool(false)
bool(false)
string(11) "Etc/Unknown"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn timezone_construction() {
    super::Case::new(
        "intl/timezone_construction.php",
        r#"<?php
// requires: intl
foreach (['US/Pacific', 'Etc/Unknown', 'utc', "UTC\0", 'GMT+0', 'GMT+00',
    'gmt+٠٣', 'GMT+𝟙', 'GMT-23:59:59'] as $id) {
    $zone = IntlTimeZone::createTimeZone($id);
    $copy = clone $zone;
    var_dump($copy->getID(), $copy->getRawOffset(), $copy->getDSTSavings(),
        $copy == $zone, $copy->hasSameRules($zone));
    if (str_starts_with($copy->getID(), 'GMT')) {
        var_dump($copy->toDateTimeZone()->getName());
    }
}
"#,
    )
    .check(
        r#"string(10) "US/Pacific"
int(-28800000)
int(3600000)
bool(true)
bool(true)
string(11) "Etc/Unknown"
int(0)
int(0)
bool(true)
bool(true)
string(11) "Etc/Unknown"
int(0)
int(3600000)
bool(true)
bool(true)
string(11) "Etc/Unknown"
int(0)
int(3600000)
bool(true)
bool(true)
string(5) "GMT+0"
int(0)
int(0)
bool(true)
bool(true)
string(6) "+00:00"
string(3) "GMT"
int(0)
int(3600000)
bool(true)
bool(true)
string(6) "+00:00"
string(9) "GMT+03:00"
int(10800000)
int(3600000)
bool(true)
bool(true)
string(6) "+03:00"
string(9) "GMT+11:00"
int(39600000)
int(3600000)
bool(true)
bool(true)
string(6) "+11:00"
string(12) "GMT-23:59:59"
int(-86399000)
int(3600000)
bool(true)
bool(true)
string(9) "-23:59:59"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn timezone_fixed_display() {
    super::Case::new("intl/timezone_fixed_display.php", r#"<?php
// requires: intl
foreach (['Etc/Unknown', 'invalid', 'GMT+1:23:45', 'GMT-03:00', 'GMT-00:00:01', 'GMT+23:59:59'] as $id) {
    $zone = IntlTimeZone::createTimeZone($id);
    foreach (['en', 'pt_PT', 'ar_EG', 'am_ET', 'en-u-nu-hanidec', 'en@numbers=bogus'] as $locale) {
        foreach (range(1, 8) as $style) {
            var_dump($zone->getDisplayName(false, $style, $locale), $zone->getDisplayName(true, $style, $locale));
        }
    }
}
"#)
        .check(r#"string(5) "GMT+0"
string(5) "GMT+0"
string(9) "GMT+00:00"
string(9) "GMT+00:00"
string(5) "GMT+0"
string(5) "GMT+0"
string(9) "GMT+00:00"
string(9) "GMT+00:00"
string(5) "+0000"
string(5) "+0000"
string(9) "GMT+00:00"
string(9) "GMT+00:00"
string(5) "GMT+0"
string(5) "GMT+0"
string(9) "GMT+00:00"
string(9) "GMT+00:00"
string(6) "+0 GMT"
string(6) "+0 GMT"
string(10) "+00:00 GMT"
string(10) "+00:00 GMT"
string(6) "+0 GMT"
string(6) "+0 GMT"
string(10) "+00:00 GMT"
string(10) "+00:00 GMT"
string(5) "+0000"
string(5) "+0000"
string(10) "+00:00 GMT"
string(10) "+00:00 GMT"
string(6) "+0 GMT"
string(6) "+0 GMT"
string(10) "+00:00 GMT"
string(10) "+00:00 GMT"
string(15) "غرينتش+٠"
string(15) "غرينتش+٠"
string(22) "غرينتش+٠٠:٠٠"
string(22) "غرينتش+٠٠:٠٠"
string(15) "غرينتش+٠"
string(15) "غرينتش+٠"
string(22) "غرينتش+٠٠:٠٠"
string(22) "غرينتش+٠٠:٠٠"
string(5) "+0000"
string(5) "+0000"
string(22) "غرينتش+٠٠:٠٠"
string(22) "غرينتش+٠٠:٠٠"
string(15) "غرينتش+٠"
string(15) "غرينتش+٠"
string(22) "غرينتش+٠٠:٠٠"
string(22) "غرينتش+٠٠:٠٠"
string(16) "ጂ ኤም ቲ+0"
string(16) "ጂ ኤም ቲ+0"
string(19) "ጂ ኤም ቲ+0000"
string(19) "ጂ ኤም ቲ+0000"
string(16) "ጂ ኤም ቲ+0"
string(16) "ጂ ኤም ቲ+0"
string(19) "ጂ ኤም ቲ+0000"
string(19) "ጂ ኤም ቲ+0000"
string(5) "+0000"
string(5) "+0000"
string(19) "ጂ ኤም ቲ+0000"
string(19) "ጂ ኤም ቲ+0000"
string(16) "ጂ ኤም ቲ+0"
string(16) "ጂ ኤም ቲ+0"
string(19) "ጂ ኤም ቲ+0000"
string(19) "ጂ ኤም ቲ+0000"
string(7) "GMT+〇"
string(7) "GMT+〇"
string(17) "GMT+〇〇:〇〇"
string(17) "GMT+〇〇:〇〇"
string(7) "GMT+〇"
string(7) "GMT+〇"
string(17) "GMT+〇〇:〇〇"
string(17) "GMT+〇〇:〇〇"
string(5) "+0000"
string(5) "+0000"
string(17) "GMT+〇〇:〇〇"
string(17) "GMT+〇〇:〇〇"
string(7) "GMT+〇"
string(7) "GMT+〇"
string(17) "GMT+〇〇:〇〇"
string(17) "GMT+〇〇:〇〇"
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(5) "GMT+0"
string(5) "GMT+0"
string(9) "GMT+00:00"
string(9) "GMT+00:00"
string(5) "GMT+0"
string(5) "GMT+1"
string(9) "GMT+00:00"
string(9) "GMT+01:00"
string(5) "+0000"
string(5) "+0000"
string(9) "GMT+00:00"
string(9) "GMT+00:00"
string(5) "GMT+0"
string(5) "GMT+0"
string(9) "GMT+00:00"
string(9) "GMT+01:00"
string(6) "+0 GMT"
string(6) "+0 GMT"
string(10) "+00:00 GMT"
string(10) "+00:00 GMT"
string(6) "+0 GMT"
string(6) "+1 GMT"
string(10) "+00:00 GMT"
string(10) "+01:00 GMT"
string(5) "+0000"
string(5) "+0000"
string(10) "+00:00 GMT"
string(10) "+00:00 GMT"
string(6) "+0 GMT"
string(6) "+0 GMT"
string(10) "+00:00 GMT"
string(10) "+01:00 GMT"
string(15) "غرينتش+٠"
string(15) "غرينتش+٠"
string(22) "غرينتش+٠٠:٠٠"
string(22) "غرينتش+٠٠:٠٠"
string(15) "غرينتش+٠"
string(15) "غرينتش+١"
string(22) "غرينتش+٠٠:٠٠"
string(22) "غرينتش+٠١:٠٠"
string(5) "+0000"
string(5) "+0000"
string(22) "غرينتش+٠٠:٠٠"
string(22) "غرينتش+٠٠:٠٠"
string(15) "غرينتش+٠"
string(15) "غرينتش+٠"
string(22) "غرينتش+٠٠:٠٠"
string(22) "غرينتش+٠١:٠٠"
string(16) "ጂ ኤም ቲ+0"
string(16) "ጂ ኤም ቲ+0"
string(19) "ጂ ኤም ቲ+0000"
string(19) "ጂ ኤም ቲ+0000"
string(16) "ጂ ኤም ቲ+0"
string(16) "ጂ ኤም ቲ+1"
string(19) "ጂ ኤም ቲ+0000"
string(19) "ጂ ኤም ቲ+0100"
string(5) "+0000"
string(5) "+0000"
string(19) "ጂ ኤም ቲ+0000"
string(19) "ጂ ኤም ቲ+0000"
string(16) "ጂ ኤም ቲ+0"
string(16) "ጂ ኤም ቲ+0"
string(19) "ጂ ኤም ቲ+0000"
string(19) "ጂ ኤም ቲ+0100"
string(7) "GMT+〇"
string(7) "GMT+〇"
string(17) "GMT+〇〇:〇〇"
string(17) "GMT+〇〇:〇〇"
string(7) "GMT+〇"
string(7) "GMT+一"
string(17) "GMT+〇〇:〇〇"
string(17) "GMT+〇一:〇〇"
string(5) "+0000"
string(5) "+0000"
string(17) "GMT+〇〇:〇〇"
string(17) "GMT+〇〇:〇〇"
string(7) "GMT+〇"
string(7) "GMT+〇"
string(17) "GMT+〇〇:〇〇"
string(17) "GMT+〇一:〇〇"
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(11) "GMT+1:23:45"
string(11) "GMT+1:23:45"
string(12) "GMT+01:23:45"
string(12) "GMT+01:23:45"
string(11) "GMT+1:23:45"
string(11) "GMT+2:23:45"
string(12) "GMT+01:23:45"
string(12) "GMT+02:23:45"
string(7) "+012345"
string(7) "+012345"
string(12) "GMT+01:23:45"
string(12) "GMT+01:23:45"
string(11) "GMT+1:23:45"
string(11) "GMT+1:23:45"
string(12) "GMT+01:23:45"
string(12) "GMT+02:23:45"
string(12) "+1:23:45 GMT"
string(12) "+1:23:45 GMT"
string(13) "+01:23:45 GMT"
string(13) "+01:23:45 GMT"
string(12) "+1:23:45 GMT"
string(12) "+2:23:45 GMT"
string(13) "+01:23:45 GMT"
string(13) "+02:23:45 GMT"
string(7) "+012345"
string(7) "+012345"
string(13) "+01:23:45 GMT"
string(13) "+01:23:45 GMT"
string(12) "+1:23:45 GMT"
string(12) "+1:23:45 GMT"
string(13) "+01:23:45 GMT"
string(13) "+02:23:45 GMT"
string(25) "غرينتش+١:٢٣:٤٥"
string(25) "غرينتش+١:٢٣:٤٥"
string(27) "غرينتش+٠١:٢٣:٤٥"
string(27) "غرينتش+٠١:٢٣:٤٥"
string(25) "غرينتش+١:٢٣:٤٥"
string(25) "غرينتش+٢:٢٣:٤٥"
string(27) "غرينتش+٠١:٢٣:٤٥"
string(27) "غرينتش+٠٢:٢٣:٤٥"
string(7) "+012345"
string(7) "+012345"
string(27) "غرينتش+٠١:٢٣:٤٥"
string(27) "غرينتش+٠١:٢٣:٤٥"
string(25) "غرينتش+١:٢٣:٤٥"
string(25) "غرينتش+١:٢٣:٤٥"
string(27) "غرينتش+٠١:٢٣:٤٥"
string(27) "غرينتش+٠٢:٢٣:٤٥"
string(20) "ጂ ኤም ቲ+12345"
string(20) "ጂ ኤም ቲ+12345"
string(21) "ጂ ኤም ቲ+012345"
string(21) "ጂ ኤም ቲ+012345"
string(20) "ጂ ኤም ቲ+12345"
string(20) "ጂ ኤም ቲ+22345"
string(21) "ጂ ኤም ቲ+012345"
string(21) "ጂ ኤም ቲ+022345"
string(7) "+012345"
string(7) "+012345"
string(21) "ጂ ኤም ቲ+012345"
string(21) "ጂ ኤም ቲ+012345"
string(20) "ጂ ኤም ቲ+12345"
string(20) "ጂ ኤም ቲ+12345"
string(21) "ጂ ኤም ቲ+012345"
string(21) "ጂ ኤም ቲ+022345"
string(21) "GMT+一:二三:四五"
string(21) "GMT+一:二三:四五"
string(24) "GMT+〇一:二三:四五"
string(24) "GMT+〇一:二三:四五"
string(21) "GMT+一:二三:四五"
string(21) "GMT+二:二三:四五"
string(24) "GMT+〇一:二三:四五"
string(24) "GMT+〇二:二三:四五"
string(7) "+012345"
string(7) "+012345"
string(24) "GMT+〇一:二三:四五"
string(24) "GMT+〇一:二三:四五"
string(21) "GMT+一:二三:四五"
string(21) "GMT+一:二三:四五"
string(24) "GMT+〇一:二三:四五"
string(24) "GMT+〇二:二三:四五"
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(5) "GMT-3"
string(5) "GMT-3"
string(9) "GMT-03:00"
string(9) "GMT-03:00"
string(5) "GMT-3"
string(5) "GMT-2"
string(9) "GMT-03:00"
string(9) "GMT-02:00"
string(5) "-0300"
string(5) "-0300"
string(9) "GMT-03:00"
string(9) "GMT-03:00"
string(5) "GMT-3"
string(5) "GMT-3"
string(9) "GMT-03:00"
string(9) "GMT-02:00"
string(6) "-3 GMT"
string(6) "-3 GMT"
string(10) "-03:00 GMT"
string(10) "-03:00 GMT"
string(6) "-3 GMT"
string(6) "-2 GMT"
string(10) "-03:00 GMT"
string(10) "-02:00 GMT"
string(5) "-0300"
string(5) "-0300"
string(10) "-03:00 GMT"
string(10) "-03:00 GMT"
string(6) "-3 GMT"
string(6) "-3 GMT"
string(10) "-03:00 GMT"
string(10) "-02:00 GMT"
string(15) "غرينتش-٣"
string(15) "غرينتش-٣"
string(22) "غرينتش-٠٣:٠٠"
string(22) "غرينتش-٠٣:٠٠"
string(15) "غرينتش-٣"
string(15) "غرينتش-٢"
string(22) "غرينتش-٠٣:٠٠"
string(22) "غرينتش-٠٢:٠٠"
string(5) "-0300"
string(5) "-0300"
string(22) "غرينتش-٠٣:٠٠"
string(22) "غرينتش-٠٣:٠٠"
string(15) "غرينتش-٣"
string(15) "غرينتش-٣"
string(22) "غرينتش-٠٣:٠٠"
string(22) "غرينتش-٠٢:٠٠"
string(16) "ጂ ኤም ቲ-3"
string(16) "ጂ ኤም ቲ-3"
string(19) "ጂ ኤም ቲ-0300"
string(19) "ጂ ኤም ቲ-0300"
string(16) "ጂ ኤም ቲ-3"
string(16) "ጂ ኤም ቲ-2"
string(19) "ጂ ኤም ቲ-0300"
string(19) "ጂ ኤም ቲ-0200"
string(5) "-0300"
string(5) "-0300"
string(19) "ጂ ኤም ቲ-0300"
string(19) "ጂ ኤም ቲ-0300"
string(16) "ጂ ኤም ቲ-3"
string(16) "ጂ ኤም ቲ-3"
string(19) "ጂ ኤም ቲ-0300"
string(19) "ጂ ኤም ቲ-0200"
string(7) "GMT-三"
string(7) "GMT-三"
string(17) "GMT-〇三:〇〇"
string(17) "GMT-〇三:〇〇"
string(7) "GMT-三"
string(7) "GMT-二"
string(17) "GMT-〇三:〇〇"
string(17) "GMT-〇二:〇〇"
string(5) "-0300"
string(5) "-0300"
string(17) "GMT-〇三:〇〇"
string(17) "GMT-〇三:〇〇"
string(7) "GMT-三"
string(7) "GMT-三"
string(17) "GMT-〇三:〇〇"
string(17) "GMT-〇二:〇〇"
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(11) "GMT-0:00:01"
string(11) "GMT-0:00:01"
string(12) "GMT-00:00:01"
string(12) "GMT-00:00:01"
string(11) "GMT-0:00:01"
string(11) "GMT+0:59:59"
string(12) "GMT-00:00:01"
string(12) "GMT+00:59:59"
string(7) "-000001"
string(7) "-000001"
string(12) "GMT-00:00:01"
string(12) "GMT-00:00:01"
string(11) "GMT-0:00:01"
string(11) "GMT-0:00:01"
string(12) "GMT-00:00:01"
string(12) "GMT+00:59:59"
string(12) "-0:00:01 GMT"
string(12) "-0:00:01 GMT"
string(13) "-00:00:01 GMT"
string(13) "-00:00:01 GMT"
string(12) "-0:00:01 GMT"
string(12) "+0:59:59 GMT"
string(13) "-00:00:01 GMT"
string(13) "+00:59:59 GMT"
string(7) "-000001"
string(7) "-000001"
string(13) "-00:00:01 GMT"
string(13) "-00:00:01 GMT"
string(12) "-0:00:01 GMT"
string(12) "-0:00:01 GMT"
string(13) "-00:00:01 GMT"
string(13) "+00:59:59 GMT"
string(25) "غرينتش-٠:٠٠:٠١"
string(25) "غرينتش-٠:٠٠:٠١"
string(27) "غرينتش-٠٠:٠٠:٠١"
string(27) "غرينتش-٠٠:٠٠:٠١"
string(25) "غرينتش-٠:٠٠:٠١"
string(25) "غرينتش+٠:٥٩:٥٩"
string(27) "غرينتش-٠٠:٠٠:٠١"
string(27) "غرينتش+٠٠:٥٩:٥٩"
string(7) "-000001"
string(7) "-000001"
string(27) "غرينتش-٠٠:٠٠:٠١"
string(27) "غرينتش-٠٠:٠٠:٠١"
string(25) "غرينتش-٠:٠٠:٠١"
string(25) "غرينتش-٠:٠٠:٠١"
string(27) "غرينتش-٠٠:٠٠:٠١"
string(27) "غرينتش+٠٠:٥٩:٥٩"
string(20) "ጂ ኤም ቲ-00001"
string(20) "ጂ ኤም ቲ-00001"
string(21) "ጂ ኤም ቲ-000001"
string(21) "ጂ ኤም ቲ-000001"
string(20) "ጂ ኤም ቲ-00001"
string(20) "ጂ ኤም ቲ+05959"
string(21) "ጂ ኤም ቲ-000001"
string(21) "ጂ ኤም ቲ+005959"
string(7) "-000001"
string(7) "-000001"
string(21) "ጂ ኤም ቲ-000001"
string(21) "ጂ ኤም ቲ-000001"
string(20) "ጂ ኤም ቲ-00001"
string(20) "ጂ ኤም ቲ-00001"
string(21) "ጂ ኤም ቲ-000001"
string(21) "ጂ ኤም ቲ+005959"
string(21) "GMT-〇:〇〇:〇一"
string(21) "GMT-〇:〇〇:〇一"
string(24) "GMT-〇〇:〇〇:〇一"
string(24) "GMT-〇〇:〇〇:〇一"
string(21) "GMT-〇:〇〇:〇一"
string(21) "GMT+〇:五九:五九"
string(24) "GMT-〇〇:〇〇:〇一"
string(24) "GMT+〇〇:五九:五九"
string(7) "-000001"
string(7) "-000001"
string(24) "GMT-〇〇:〇〇:〇一"
string(24) "GMT-〇〇:〇〇:〇一"
string(21) "GMT-〇:〇〇:〇一"
string(21) "GMT-〇:〇〇:〇一"
string(24) "GMT-〇〇:〇〇:〇一"
string(24) "GMT+〇〇:五九:五九"
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(12) "GMT+23:59:59"
string(12) "GMT+23:59:59"
string(12) "GMT+23:59:59"
string(12) "GMT+23:59:59"
string(12) "GMT+23:59:59"
string(0) ""
string(12) "GMT+23:59:59"
string(0) ""
string(7) "+235959"
string(7) "+235959"
string(12) "GMT+23:59:59"
string(12) "GMT+23:59:59"
string(12) "GMT+23:59:59"
string(12) "GMT+23:59:59"
string(12) "GMT+23:59:59"
string(0) ""
string(13) "+23:59:59 GMT"
string(13) "+23:59:59 GMT"
string(13) "+23:59:59 GMT"
string(13) "+23:59:59 GMT"
string(13) "+23:59:59 GMT"
string(0) ""
string(13) "+23:59:59 GMT"
string(0) ""
string(7) "+235959"
string(7) "+235959"
string(13) "+23:59:59 GMT"
string(13) "+23:59:59 GMT"
string(13) "+23:59:59 GMT"
string(13) "+23:59:59 GMT"
string(13) "+23:59:59 GMT"
string(0) ""
string(27) "غرينتش+٢٣:٥٩:٥٩"
string(27) "غرينتش+٢٣:٥٩:٥٩"
string(27) "غرينتش+٢٣:٥٩:٥٩"
string(27) "غرينتش+٢٣:٥٩:٥٩"
string(27) "غرينتش+٢٣:٥٩:٥٩"
string(0) ""
string(27) "غرينتش+٢٣:٥٩:٥٩"
string(0) ""
string(7) "+235959"
string(7) "+235959"
string(27) "غرينتش+٢٣:٥٩:٥٩"
string(27) "غرينتش+٢٣:٥٩:٥٩"
string(27) "غرينتش+٢٣:٥٩:٥٩"
string(27) "غرينتش+٢٣:٥٩:٥٩"
string(27) "غرينتش+٢٣:٥٩:٥٩"
string(0) ""
string(21) "ጂ ኤም ቲ+235959"
string(21) "ጂ ኤም ቲ+235959"
string(21) "ጂ ኤም ቲ+235959"
string(21) "ጂ ኤም ቲ+235959"
string(21) "ጂ ኤም ቲ+235959"
string(0) ""
string(21) "ጂ ኤም ቲ+235959"
string(0) ""
string(7) "+235959"
string(7) "+235959"
string(21) "ጂ ኤም ቲ+235959"
string(21) "ጂ ኤም ቲ+235959"
string(21) "ጂ ኤም ቲ+235959"
string(21) "ጂ ኤም ቲ+235959"
string(21) "ጂ ኤም ቲ+235959"
string(0) ""
string(24) "GMT+二三:五九:五九"
string(24) "GMT+二三:五九:五九"
string(24) "GMT+二三:五九:五九"
string(24) "GMT+二三:五九:五九"
string(24) "GMT+二三:五九:五九"
string(0) ""
string(24) "GMT+二三:五九:五九"
string(0) ""
string(7) "+235959"
string(7) "+235959"
string(24) "GMT+二三:五九:五九"
string(24) "GMT+二三:五九:五九"
string(24) "GMT+二三:五九:五九"
string(24) "GMT+二三:五九:五九"
string(24) "GMT+二三:五九:五九"
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn timezone_host_default() {
    super::Case::new(
        "intl/timezone_host_default.php",
        r#"<?php
// requires: intl
putenv('TZ=XXX3');
$zone = IntlTimeZone::createDefault();
$copy = clone $zone;
var_dump($zone, $copy == $zone, $copy->getRawOffset(), $copy->getDSTSavings(),
    $copy->useDaylightTime(), $copy->hasSameRules(IntlTimeZone::createTimeZone('GMT-03:00')));
var_dump($copy->getOffset(0, false, $raw, $dst), $raw, $dst);
foreach (range(1, 8) as $style) {
    echo $copy->getDisplayName(false, $style, 'en'), '|',
        $copy->getDisplayName(true, $style, 'pt_PT'), "\n";
}
putenv('TZ=Asia/Tokyo');
var_dump(IntlTimeZone::createDefault()->getID());
"#,
    )
    .check(
        r#"object(IntlTimeZone)#@ID1@ (4) {
  ["valid"]=>
  bool(true)
  ["id"]=>
  string(4) "XXX3"
  ["rawOffset"]=>
  int(-10800000)
  ["currentOffset"]=>
  int(-10800000)
}
bool(true)
int(-10800000)
int(3600000)
bool(false)
bool(true)
bool(true)
int(-10800000)
int(0)
GMT-3|-3 GMT
GMT-03:00|-03:00 GMT
GMT-3|-2 GMT
GMT-03:00|-02:00 GMT
-0300|-0300
GMT-03:00|-03:00 GMT
GMT-3|-3 GMT
GMT-03:00|-02:00 GMT
string(4) "XXX3"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn timezone_host_default_cache() {
    super::Case::new(
        "intl/timezone_host_default_cache.php",
        r#"<?php
// requires: intl
putenv('TZ=UTC');
IntlCalendar::createInstance('Europe/Paris');
putenv('TZ=Asia/Tokyo');
var_dump(IntlTimeZone::createDefault()->getID());
"#,
    )
    .check(b"string(3) \"UTC\"\n", 0);
}

#[cfg(feature = "ext-intl")]
#[test]
fn timezone_offsets() {
    super::Case::new(
        "intl/timezone_offsets.php",
        r#"<?php
// requires: intl
foreach ([
    'America/New_York' => [
        '1800-01-01 00:00', '2000-04-02 02:30', '2000-10-29 01:30',
        '2050-03-13 02:30', '2050-11-06 01:30',
    ],
    'Australia/Lord_Howe' => ['2050-01-01 00:00', '2050-04-03 01:45'],
    'Europe/London' => ['2050-03-27 00:59:59.999', '2050-03-27 01:00:00'],
    'US/Pacific' => ['1945-08-14 23:00', '2050-07-01 00:00'],
] as $id => $dates) {
    $zone = IntlTimeZone::createTimeZone($id);
    foreach ($dates as $date) {
        $time = new DateTimeImmutable($date, new DateTimeZone('UTC'));
        $millis = $time->getTimestamp() * 1000.0 + (int) $time->format('v');
        foreach ([false, true] as $local) {
            $zone->getOffset($millis, $local, $raw, $dst);
            echo "$id $date ", (int) $local, " $raw $dst\n";
        }
    }
}

foreach ([
    IntlTimeZone::createTimeZone('Europe/London'),
    IntlTimeZone::createTimeZone('GMT+04:00'),
    IntlTimeZone::getGMT(),
] as $zone) {
    foreach ([NAN, INF, -INF] as $millis) {
        $raw = $dst = -1;
        var_dump($zone->getOffset($millis, false, $raw, $dst), $raw, $dst);
        echo intl_get_error_message(), "\n", $zone->getErrorMessage(), "\n";
    }
}
"#,
    )
    .check(
        r#"America/New_York 1800-01-01 00:00 0 -17762000 0
America/New_York 1800-01-01 00:00 1 -17762000 0
America/New_York 2000-04-02 02:30 0 -18000000 0
America/New_York 2000-04-02 02:30 1 -18000000 0
America/New_York 2000-10-29 01:30 0 -18000000 3600000
America/New_York 2000-10-29 01:30 1 -18000000 0
America/New_York 2050-03-13 02:30 0 -18000000 0
America/New_York 2050-03-13 02:30 1 -18000000 0
America/New_York 2050-11-06 01:30 0 -18000000 3600000
America/New_York 2050-11-06 01:30 1 -18000000 0
Australia/Lord_Howe 2050-01-01 00:00 0 37800000 1800000
Australia/Lord_Howe 2050-01-01 00:00 1 37800000 1800000
Australia/Lord_Howe 2050-04-03 01:45 0 37800000 0
Australia/Lord_Howe 2050-04-03 01:45 1 37800000 0
Europe/London 2050-03-27 00:59:59.999 0 0 0
Europe/London 2050-03-27 00:59:59.999 1 0 0
Europe/London 2050-03-27 01:00:00 0 0 3600000
Europe/London 2050-03-27 01:00:00 1 0 0
US/Pacific 1945-08-14 23:00 0 -28800000 3600000
US/Pacific 1945-08-14 23:00 1 -28800000 3600000
US/Pacific 2050-07-01 00:00 0 -28800000 3600000
US/Pacific 2050-07-01 00:00 1 -28800000 3600000
bool(true)
int(-75000)
int(0)
U_ZERO_ERROR
U_ZERO_ERROR
bool(false)
int(-1)
int(-1)
IntlTimeZone::getOffset(): error obtaining offset: U_ILLEGAL_ARGUMENT_ERROR
IntlTimeZone::getOffset(): error obtaining offset: U_ILLEGAL_ARGUMENT_ERROR
bool(true)
int(-75000)
int(0)
U_ZERO_ERROR
U_ZERO_ERROR
bool(true)
int(14400000)
int(0)
U_ZERO_ERROR
U_ZERO_ERROR
bool(false)
int(-1)
int(-1)
IntlTimeZone::getOffset(): error obtaining offset: U_ILLEGAL_ARGUMENT_ERROR
IntlTimeZone::getOffset(): error obtaining offset: U_ILLEGAL_ARGUMENT_ERROR
bool(false)
int(-1)
int(-1)
IntlTimeZone::getOffset(): error obtaining offset: U_ILLEGAL_ARGUMENT_ERROR
IntlTimeZone::getOffset(): error obtaining offset: U_ILLEGAL_ARGUMENT_ERROR
bool(true)
int(0)
int(0)
U_ZERO_ERROR
U_ZERO_ERROR
bool(false)
int(-1)
int(-1)
IntlTimeZone::getOffset(): error obtaining offset: U_ILLEGAL_ARGUMENT_ERROR
IntlTimeZone::getOffset(): error obtaining offset: U_ILLEGAL_ARGUMENT_ERROR
bool(false)
int(-1)
int(-1)
IntlTimeZone::getOffset(): error obtaining offset: U_ILLEGAL_ARGUMENT_ERROR
IntlTimeZone::getOffset(): error obtaining offset: U_ILLEGAL_ARGUMENT_ERROR
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn windows_timezone_mapping() {
    super::Case::new("intl/windows_timezone_mapping.php", r#"<?php
foreach ([
    ['Pacific Standard Time', 'CA'],
    ['Romance Standard Time', 'BE'],
    ['Romance Standard Time', 'be'],
    ['Romance Standard Time', "BE\0ignored"],
    ["Romance Standard Time\0ignored", 'BE'],
    ['India Standard Time', null],
    ['unknown', null],
    ["\xff", null],
] as [$name, $region]) {
    var_dump(IntlTimeZone::getIDForWindowsID($name, $region), intl_get_error_code());
}

foreach ([
    "America/New_York\0suffix", "US/Eastern", "America/New_York\0suffix",
    "America/New_York", "America/New_York\0suffix",
    'Asia/Kolkata', 'GMT+0', 'GMT+00:00', 'utc', "\xff",
] as $zone) {
    var_dump(IntlTimeZone::getWindowsID($zone), intl_get_error_code(), intl_get_error_message());
}
"#)
        .check(r#"string(19) "America/Los_Angeles"
int(0)
string(15) "Europe/Brussels"
int(0)
string(12) "Europe/Paris"
int(0)
string(15) "Europe/Brussels"
int(0)
string(15) "Europe/Brussels"
int(0)
string(13) "Asia/Calcutta"
int(0)
bool(false)
int(1)
bool(false)
int(10)
bool(false)
int(1)
string(79) "IntlTimeZone::getWindowsID(): unknown system timezone: U_ILLEGAL_ARGUMENT_ERROR"
string(21) "Eastern Standard Time"
int(0)
string(67) "IntlTimeZone::getWindowsID(): unknown system timezone: U_ZERO_ERROR"
bool(false)
int(1)
string(79) "IntlTimeZone::getWindowsID(): unknown system timezone: U_ILLEGAL_ARGUMENT_ERROR"
string(21) "Eastern Standard Time"
int(0)
string(67) "IntlTimeZone::getWindowsID(): unknown system timezone: U_ZERO_ERROR"
string(21) "Eastern Standard Time"
int(0)
string(67) "IntlTimeZone::getWindowsID(): unknown system timezone: U_ZERO_ERROR"
string(19) "India Standard Time"
int(0)
string(67) "IntlTimeZone::getWindowsID(): unknown system timezone: U_ZERO_ERROR"
string(3) "UTC"
int(0)
string(67) "IntlTimeZone::getWindowsID(): unknown system timezone: U_ZERO_ERROR"
bool(false)
int(1)
string(79) "IntlTimeZone::getWindowsID(): unknown system timezone: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
int(1)
string(79) "IntlTimeZone::getWindowsID(): unknown system timezone: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
int(10)
string(92) "IntlTimeZone::getWindowsID(): could not convert time zone id to UTF-16: U_INVALID_CHAR_FOUND"
"#.as_bytes(), 0);
}
