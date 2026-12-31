#[test]
fn engines() {
    super::Case::new("random/engines.php", r#"<?php
// Engine generation, state serialization and cloning must match PHP byte for
// byte (ext/random/tests/02_engine's reference vectors).
use Random\Engine\Mt19937;
use Random\Engine\PcgOneseq128XslRr64;
use Random\Engine\Xoshiro256StarStar;

function t($f) {
    try {
        var_dump($f());
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

foreach ([new Mt19937(1234), new PcgOneseq128XslRr64(1234), new Xoshiro256StarStar(1234)] as $e) {
    echo $e::class, "\n";
    for ($i = 0; $i < 10_000; $i++) {
        $e->generate();
    }
    echo bin2hex($e->generate()), "\n";
    var_dump($e);
}

$p = new PcgOneseq128XslRr64(1234);
for ($i = 0; $i < 10_000; $i++) {
    $p->generate();
}
$p->jump(1234567);
echo bin2hex($p->generate()), "\n";

$x = new Xoshiro256StarStar(1234);
for ($i = 0; $i < 10_000; $i++) {
    $x->generate();
}
$x->jump();
$x->jumpLong();
echo bin2hex($x->generate()), "\n";

// string seeds
var_dump(new PcgOneseq128XslRr64(str_repeat("\x01\x02\x03\x04\x05\x06\x07\x08", 2)));
var_dump(new Xoshiro256StarStar(str_repeat("\x01\x02\x03\x04\x05\x06\x07\x08", 4)));

// round trip preserves the sequence, and clone copies the state
foreach ([new Mt19937(99), new PcgOneseq128XslRr64(99), new Xoshiro256StarStar(99)] as $e) {
    for ($i = 0; $i < 777; $i++) {
        $e->generate();
    }
    $copy = unserialize(serialize($e));
    $clone = clone $e;
    $same = true;
    for ($i = 0; $i < 555; $i++) {
        $v = $e->generate();
        $same = $same && $v === $copy->generate() && $v === $clone->generate();
    }
    echo $e::class, " ", $same ? "same" : "differs", "\n";
}

t(fn() => new Mt19937(1234, 2));
t(fn() => new PcgOneseq128XslRr64("short"));
t(fn() => new Xoshiro256StarStar(str_repeat("\0", 32)));
t(fn() => (new PcgOneseq128XslRr64(1))->jump(-1));
t(fn() => clone new Random\Engine\Secure);
t(fn() => new Random\Engine\Secure);
t(fn() => unserialize('O:32:"Random\Engine\Xoshiro256StarStar":2:{i:0;a:0:{}i:1;a:4:{i:0;s:16:"0000000000000000";i:1;s:16:"0000000000000000";i:2;s:16:"0000000000000000";i:3;s:16:"0000000000000000";}}'));
t(fn() => unserialize('O:21:"Random\Engine\Mt19937":2:{i:0;a:0:{}i:1;a:3:{i:0;s:8:"5aa6b986";i:1;s:8:"60cc1486";i:2;s:8:"c0b631ca";}}'));
var_dump((new ReflectionClass('Random\Engine\Secure'))->getInterfaceNames());
"#)
        .check(r#"Random\Engine\Mt19937
60fe95d9
object(Random\Engine\Mt19937)#@ID1@ (1) {
  ["__states"]=>
  array(626) {
    [0]=>
    string(8) "2e361799"
    [1]=>
    string(8) "9c04b5ce"
    [2]=>
    string(8) "e18a62cc"
    [3]=>
    string(8) "4d1bec53"
    [4]=>
    string(8) "78aa0c59"
    [5]=>
    string(8) "e07b21f6"
    [6]=>
    string(8) "a3dc1bee"
    [7]=>
    string(8) "9c86c2ac"
    [8]=>
    string(8) "9e11219e"
    [9]=>
    string(8) "340e3f39"
    [10]=>
    string(8) "c0a64d95"
    [11]=>
    string(8) "6614d97f"
    [12]=>
    string(8) "752b0989"
    [13]=>
    string(8) "b6c9799c"
    [14]=>
    string(8) "008614a6"
    [15]=>
    string(8) "a298b940"
    [16]=>
    string(8) "26189534"
    [17]=>
    string(8) "23e67464"
    [18]=>
    string(8) "bb1d9996"
    [19]=>
    string(8) "249ef759"
    [20]=>
    string(8) "d578b691"
    [21]=>
    string(8) "4a0920b0"
    [22]=>
    string(8) "01d27a7a"
    [23]=>
    string(8) "500d8ee0"
    [24]=>
    string(8) "6ea5423e"
    [25]=>
    string(8) "8b167fe4"
    [26]=>
    string(8) "ab386a9d"
    [27]=>
    string(8) "317567ce"
    [28]=>
    string(8) "e6f64bd6"
    [29]=>
    string(8) "db147f50"
    [30]=>
    string(8) "004102c8"
    [31]=>
    string(8) "7dd337c1"
    [32]=>
    string(8) "84b4b976"
    [33]=>
    string(8) "f15d6012"
    [34]=>
    string(8) "7011d802"
    [35]=>
    string(8) "02505d1f"
    [36]=>
    string(8) "3fba4ff9"
    [37]=>
    string(8) "e25ee081"
    [38]=>
    string(8) "c7288fc9"
    [39]=>
    string(8) "6d4b19e9"
    [40]=>
    string(8) "5cde7fe0"
    [41]=>
    string(8) "6a37e9e9"
    [42]=>
    string(8) "441c13b3"
    [43]=>
    string(8) "42221548"
    [44]=>
    string(8) "635c49b0"
    [45]=>
    string(8) "470060ac"
    [46]=>
    string(8) "f7377083"
    [47]=>
    string(8) "6f7a18fb"
    [48]=>
    string(8) "c1b9be7d"
    [49]=>
    string(8) "008b8260"
    [50]=>
    string(8) "d55791eb"
    [51]=>
    string(8) "e94568f3"
    [52]=>
    string(8) "12150003"
    [53]=>
    string(8) "059863f1"
    [54]=>
    string(8) "819a2055"
    [55]=>
    string(8) "0ac891bc"
    [56]=>
    string(8) "3cb2484a"
    [57]=>
    string(8) "a549c5d7"
    [58]=>
    string(8) "54b3b322"
    [59]=>
    string(8) "b5f98832"
    [60]=>
    string(8) "f9d178c8"
    [61]=>
    string(8) "ffece3e4"
    [62]=>
    string(8) "4a9674a6"
    [63]=>
    string(8) "9284a4bb"
    [64]=>
    string(8) "b4d56681"
    [65]=>
    string(8) "27bda5cb"
    [66]=>
    string(8) "3b7cdab7"
    [67]=>
    string(8) "3a517f54"
    [68]=>
    string(8) "7944eb03"
    [69]=>
    string(8) "4cddd064"
    [70]=>
    string(8) "423b940f"
    [71]=>
    string(8) "3d12d3d0"
    [72]=>
    string(8) "69181928"
    [73]=>
    string(8) "21648c98"
    [74]=>
    string(8) "43a75585"
    [75]=>
    string(8) "d9255e86"
    [76]=>
    string(8) "ea6e907d"
    [77]=>
    string(8) "d667eb13"
    [78]=>
    string(8) "99000c41"
    [79]=>
    string(8) "5657d87f"
    [80]=>
    string(8) "03a4b8c1"
    [81]=>
    string(8) "5fe7c7b6"
    [82]=>
    string(8) "5ad6db6b"
    [83]=>
    string(8) "8cb969bb"
    [84]=>
    string(8) "4caa7054"
    [85]=>
    string(8) "185a9c4f"
    [86]=>
    string(8) "d0582a18"
    [87]=>
    string(8) "70cbd263"
    [88]=>
    string(8) "ae624dd9"
    [89]=>
    string(8) "e7b92abb"
    [90]=>
    string(8) "5ffa110e"
    [91]=>
    string(8) "18695420"
    [92]=>
    string(8) "afca8a00"
    [93]=>
    string(8) "20a8f7c1"
    [94]=>
    string(8) "2259b4fc"
    [95]=>
    string(8) "13d6edbb"
    [96]=>
    string(8) "2532934a"
    [97]=>
    string(8) "a04e0972"
    [98]=>
    string(8) "307ea0a1"
    [99]=>
    string(8) "8c6246a1"
    [100]=>
    string(8) "0f0b34fd"
    [101]=>
    string(8) "45fac323"
    [102]=>
    string(8) "018fe6a6"
    [103]=>
    string(8) "35b873b8"
    [104]=>
    string(8) "952ff253"
    [105]=>
    string(8) "7cfb27a0"
    [106]=>
    string(8) "015d9c06"
    [107]=>
    string(8) "3a23681f"
    [108]=>
    string(8) "118e51e1"
    [109]=>
    string(8) "49e3688d"
    [110]=>
    string(8) "cf3b49f8"
    [111]=>
    string(8) "ca9bb378"
    [112]=>
    string(8) "83d35aa5"
    [113]=>
    string(8) "1b09802f"
    [114]=>
    string(8) "132256ea"
    [115]=>
    string(8) "ba8ea127"
    [116]=>
    string(8) "95ca3d07"
    [117]=>
    string(8) "d2e29ee6"
    [118]=>
    string(8) "80671448"
    [119]=>
    string(8) "a68d4641"
    [120]=>
    string(8) "2fdf6d58"
    [121]=>
    string(8) "ba576fa2"
    [122]=>
    string(8) "805abd3f"
    [123]=>
    string(8) "dd3b41f7"
    [124]=>
    string(8) "628a3d59"
    [125]=>
    string(8) "e5221a5c"
    [126]=>
    string(8) "c16360f3"
    [127]=>
    string(8) "c844910d"
    [128]=>
    string(8) "3136f7cb"
    [129]=>
    string(8) "84794c82"
    [130]=>
    string(8) "561dd05f"
    [131]=>
    string(8) "1c874769"
    [132]=>
    string(8) "547644a9"
    [133]=>
    string(8) "d4c899c8"
    [134]=>
    string(8) "b6fcc7a4"
    [135]=>
    string(8) "8e582b84"
    [136]=>
    string(8) "e1bc976c"
    [137]=>
    string(8) "0f776247"
    [138]=>
    string(8) "9eecfacd"
    [139]=>
    string(8) "c29d5fe3"
    [140]=>
    string(8) "b392b1ad"
    [141]=>
    string(8) "186c6e86"
    [142]=>
    string(8) "f5aea4f2"
    [143]=>
    string(8) "f2ec988b"
    [144]=>
    string(8) "26ece433"
    [145]=>
    string(8) "a748b040"
    [146]=>
    string(8) "399f6812"
    [147]=>
    string(8) "ce2e95d3"
    [148]=>
    string(8) "78aa1f7d"
    [149]=>
    string(8) "7a3b2a8e"
    [150]=>
    string(8) "23fffced"
    [151]=>
    string(8) "9d7ace8d"
    [152]=>
    string(8) "75dbab3e"
    [153]=>
    string(8) "240fc228"
    [154]=>
    string(8) "99dce5d9"
    [155]=>
    string(8) "d6e83fd2"
    [156]=>
    string(8) "80910bad"
    [157]=>
    string(8) "7b543fe7"
    [158]=>
    string(8) "a55f8d17"
    [159]=>
    string(8) "856aba66"
    [160]=>
    string(8) "148012c5"
    [161]=>
    string(8) "714d6ea3"
    [162]=>
    string(8) "b3c451d3"
    [163]=>
    string(8) "197a3c6d"
    [164]=>
    string(8) "6cbfb3ab"
    [165]=>
    string(8) "3a3a0f00"
    [166]=>
    string(8) "d5c0b59c"
    [167]=>
    string(8) "9b6a62fb"
    [168]=>
    string(8) "df8c3e7b"
    [169]=>
    string(8) "95865fa8"
    [170]=>
    string(8) "38b49db6"
    [171]=>
    string(8) "32cdaccd"
    [172]=>
    string(8) "89e189ed"
    [173]=>
    string(8) "8b10c948"
    [174]=>
    string(8) "275af379"
    [175]=>
    string(8) "c91689c1"
    [176]=>
    string(8) "096d5f2f"
    [177]=>
    string(8) "b5b209cb"
    [178]=>
    string(8) "a0c5b035"
    [179]=>
    string(8) "7647bc25"
    [180]=>
    string(8) "cabc94c5"
    [181]=>
    string(8) "c104ef7a"
    [182]=>
    string(8) "bb25cf1b"
    [183]=>
    string(8) "8e97fbe0"
    [184]=>
    string(8) "5d76dba8"
    [185]=>
    string(8) "2e70aa44"
    [186]=>
    string(8) "ddedf091"
    [187]=>
    string(8) "0ba9c1cc"
    [188]=>
    string(8) "47dc9698"
    [189]=>
    string(8) "b96bd2d8"
    [190]=>
    string(8) "f53535b4"
    [191]=>
    string(8) "cd037eac"
    [192]=>
    string(8) "03228b0e"
    [193]=>
    string(8) "4ef584dc"
    [194]=>
    string(8) "c035daf6"
    [195]=>
    string(8) "dd621492"
    [196]=>
    string(8) "90a45ebd"
    [197]=>
    string(8) "ca0309c3"
    [198]=>
    string(8) "4d706f09"
    [199]=>
    string(8) "f5ddbcbd"
    [200]=>
    string(8) "f8797f5b"
    [201]=>
    string(8) "3ee79ddd"
    [202]=>
    string(8) "7b0f25f0"
    [203]=>
    string(8) "08013d8c"
    [204]=>
    string(8) "3376d82d"
    [205]=>
    string(8) "b9b2488f"
    [206]=>
    string(8) "50ce1a4c"
    [207]=>
    string(8) "17acdac3"
    [208]=>
    string(8) "df4301b7"
    [209]=>
    string(8) "0d80874a"
    [210]=>
    string(8) "5004d74c"
    [211]=>
    string(8) "ab7dca2f"
    [212]=>
    string(8) "b706fc24"
    [213]=>
    string(8) "675b2dd3"
    [214]=>
    string(8) "d01a61c8"
    [215]=>
    string(8) "003103e2"
    [216]=>
    string(8) "4837c6f0"
    [217]=>
    string(8) "7310555f"
    [218]=>
    string(8) "d448c305"
    [219]=>
    string(8) "fdb71388"
    [220]=>
    string(8) "03b158d6"
    [221]=>
    string(8) "6bd72a58"
    [222]=>
    string(8) "0c16cccc"
    [223]=>
    string(8) "c1f94b2a"
    [224]=>
    string(8) "48cfda1f"
    [225]=>
    string(8) "86075a93"
    [226]=>
    string(8) "9ba1b40d"
    [227]=>
    string(8) "2f5e169d"
    [228]=>
    string(8) "11667e8a"
    [229]=>
    string(8) "08733f2d"
    [230]=>
    string(8) "a4920953"
    [231]=>
    string(8) "e3c50ad7"
    [232]=>
    string(8) "13e1b13f"
    [233]=>
    string(8) "cad201d8"
    [234]=>
    string(8) "e7fefa85"
    [235]=>
    string(8) "a700a9f1"
    [236]=>
    string(8) "b61e64d2"
    [237]=>
    string(8) "f5174d88"
    [238]=>
    string(8) "0f820a4f"
    [239]=>
    string(8) "91a6d972"
    [240]=>
    string(8) "59163e5a"
    [241]=>
    string(8) "d58e7288"
    [242]=>
    string(8) "1b25bf03"
    [243]=>
    string(8) "e5e7b1b4"
    [244]=>
    string(8) "9859fb89"
    [245]=>
    string(8) "ab1570a1"
    [246]=>
    string(8) "ddb59834"
    [247]=>
    string(8) "4005010c"
    [248]=>
    string(8) "10b620cc"
    [249]=>
    string(8) "e6c54714"
    [250]=>
    string(8) "e6c06256"
    [251]=>
    string(8) "0a04bc93"
    [252]=>
    string(8) "ffcc555b"
    [253]=>
    string(8) "9ec0ae78"
    [254]=>
    string(8) "0d31409e"
    [255]=>
    string(8) "0f07af8c"
    [256]=>
    string(8) "744385f8"
    [257]=>
    string(8) "b1df2bc1"
    [258]=>
    string(8) "6deeaa2b"
    [259]=>
    string(8) "99874e7a"
    [260]=>
    string(8) "c1fefead"
    [261]=>
    string(8) "3b4d3b9e"
    [262]=>
    string(8) "a97fa42f"
    [263]=>
    string(8) "4eeb78fb"
    [264]=>
    string(8) "2c778b40"
    [265]=>
    string(8) "beee3ab2"
    [266]=>
    string(8) "f0b1f084"
    [267]=>
    string(8) "d32ffa07"
    [268]=>
    string(8) "6e1d2de5"
    [269]=>
    string(8) "d1f1f82f"
    [270]=>
    string(8) "b1450c24"
    [271]=>
    string(8) "10ca749d"
    [272]=>
    string(8) "f5164e1a"
    [273]=>
    string(8) "c81f8510"
    [274]=>
    string(8) "b4f12e30"
    [275]=>
    string(8) "5d5f9282"
    [276]=>
    string(8) "23db07fb"
    [277]=>
    string(8) "dd293ed3"
    [278]=>
    string(8) "22721a83"
    [279]=>
    string(8) "0515f3c1"
    [280]=>
    string(8) "6c52ab96"
    [281]=>
    string(8) "6fe89292"
    [282]=>
    string(8) "2a3f32c6"
    [283]=>
    string(8) "a41105bf"
    [284]=>
    string(8) "e671af66"
    [285]=>
    string(8) "8a4dfb9e"
    [286]=>
    string(8) "c40a4e5f"
    [287]=>
    string(8) "a45e0f7d"
    [288]=>
    string(8) "54e4681b"
    [289]=>
    string(8) "b8c05197"
    [290]=>
    string(8) "6e8c54af"
    [291]=>
    string(8) "a523dd4c"
    [292]=>
    string(8) "af351504"
    [293]=>
    string(8) "f1890862"
    [294]=>
    string(8) "eed8a537"
    [295]=>
    string(8) "78964fd7"
    [296]=>
    string(8) "7a274c8c"
    [297]=>
    string(8) "c7f97624"
    [298]=>
    string(8) "dcdfff53"
    [299]=>
    string(8) "df90da2a"
    [300]=>
    string(8) "c1d3c4c1"
    [301]=>
    string(8) "7c95f14a"
    [302]=>
    string(8) "674ce0b8"
    [303]=>
    string(8) "710edd63"
    [304]=>
    string(8) "bfc2ec7c"
    [305]=>
    string(8) "a0fbb1b8"
    [306]=>
    string(8) "a55879f8"
    [307]=>
    string(8) "0617c75c"
    [308]=>
    string(8) "8080f509"
    [309]=>
    string(8) "1398ac7b"
    [310]=>
    string(8) "3ea67e40"
    [311]=>
    string(8) "f8a31e55"
    [312]=>
    string(8) "128f79f4"
    [313]=>
    string(8) "3347f6c3"
    [314]=>
    string(8) "0364f976"
    [315]=>
    string(8) "09e9b60b"
    [316]=>
    string(8) "f2922069"
    [317]=>
    string(8) "fd104da9"
    [318]=>
    string(8) "8b332a09"
    [319]=>
    string(8) "72c61c49"
    [320]=>
    string(8) "1f4ed216"
    [321]=>
    string(8) "a53700d7"
    [322]=>
    string(8) "b60b0789"
    [323]=>
    string(8) "3b99d21b"
    [324]=>
    string(8) "664f44b1"
    [325]=>
    string(8) "d5722a10"
    [326]=>
    string(8) "b73bc46c"
    [327]=>
    string(8) "68574a74"
    [328]=>
    string(8) "338910ea"
    [329]=>
    string(8) "7148efd9"
    [330]=>
    string(8) "2f200489"
    [331]=>
    string(8) "913bf397"
    [332]=>
    string(8) "8a74b168"
    [333]=>
    string(8) "c9c0de68"
    [334]=>
    string(8) "e3b56ade"
    [335]=>
    string(8) "d80a4acf"
    [336]=>
    string(8) "8f071fb7"
    [337]=>
    string(8) "a86b1cf8"
    [338]=>
    string(8) "b2c3ca94"
    [339]=>
    string(8) "e5a4cc2f"
    [340]=>
    string(8) "ff8068ac"
    [341]=>
    string(8) "20db0060"
    [342]=>
    string(8) "0566aeee"
    [343]=>
    string(8) "1a55f03d"
    [344]=>
    string(8) "bf21ac6c"
    [345]=>
    string(8) "ddd381f0"
    [346]=>
    string(8) "1cd56130"
    [347]=>
    string(8) "b6fe2a6e"
    [348]=>
    string(8) "3d8b99e0"
    [349]=>
    string(8) "87b4b90f"
    [350]=>
    string(8) "f7bdc980"
    [351]=>
    string(8) "d3efbcaf"
    [352]=>
    string(8) "47022971"
    [353]=>
    string(8) "01125a0e"
    [354]=>
    string(8) "32de2a8a"
    [355]=>
    string(8) "e250f71e"
    [356]=>
    string(8) "d25b2bda"
    [357]=>
    string(8) "e0efbc40"
    [358]=>
    string(8) "d98dba43"
    [359]=>
    string(8) "d7f1e708"
    [360]=>
    string(8) "d1d6577a"
    [361]=>
    string(8) "1a4942e2"
    [362]=>
    string(8) "da61c0ca"
    [363]=>
    string(8) "59df0d91"
    [364]=>
    string(8) "55d74b25"
    [365]=>
    string(8) "b1241dd4"
    [366]=>
    string(8) "df88534e"
    [367]=>
    string(8) "3c009619"
    [368]=>
    string(8) "ae2d9a45"
    [369]=>
    string(8) "fc04e890"
    [370]=>
    string(8) "365f1a4c"
    [371]=>
    string(8) "64198d23"
    [372]=>
    string(8) "54bd7ac6"
    [373]=>
    string(8) "00e04c67"
    [374]=>
    string(8) "c0ece696"
    [375]=>
    string(8) "57410762"
    [376]=>
    string(8) "a028b982"
    [377]=>
    string(8) "90d430e7"
    [378]=>
    string(8) "8f174c58"
    [379]=>
    string(8) "a88ac333"
    [380]=>
    string(8) "fb62bce2"
    [381]=>
    string(8) "6f502b84"
    [382]=>
    string(8) "a5895456"
    [383]=>
    string(8) "86aebe83"
    [384]=>
    string(8) "a426d96c"
    [385]=>
    string(8) "4b855e87"
    [386]=>
    string(8) "f5006ab8"
    [387]=>
    string(8) "9f650a39"
    [388]=>
    string(8) "267417a0"
    [389]=>
    string(8) "0efac579"
    [390]=>
    string(8) "a22da861"
    [391]=>
    string(8) "820e8807"
    [392]=>
    string(8) "5807e648"
    [393]=>
    string(8) "4f701733"
    [394]=>
    string(8) "8691c913"
    [395]=>
    string(8) "0af950b1"
    [396]=>
    string(8) "d1e775bd"
    [397]=>
    string(8) "04c38a06"
    [398]=>
    string(8) "ff7c3207"
    [399]=>
    string(8) "4d7525bd"
    [400]=>
    string(8) "94116116"
    [401]=>
    string(8) "cd79f2f8"
    [402]=>
    string(8) "f77e679e"
    [403]=>
    string(8) "6ef1ec2e"
    [404]=>
    string(8) "baefe32a"
    [405]=>
    string(8) "3d57ba34"
    [406]=>
    string(8) "9cf98406"
    [407]=>
    string(8) "7e46bb86"
    [408]=>
    string(8) "d62d2897"
    [409]=>
    string(8) "3b2fc3d7"
    [410]=>
    string(8) "f5cc5e77"
    [411]=>
    string(8) "2da443d9"
    [412]=>
    string(8) "45e6e6cb"
    [413]=>
    string(8) "807f1748"
    [414]=>
    string(8) "d90e3c68"
    [415]=>
    string(8) "a0f70fdc"
    [416]=>
    string(8) "c97569b8"
    [417]=>
    string(8) "5a1a35ec"
    [418]=>
    string(8) "c3c1c7cd"
    [419]=>
    string(8) "7b229b81"
    [420]=>
    string(8) "2df6aa8c"
    [421]=>
    string(8) "020de953"
    [422]=>
    string(8) "b69ad66d"
    [423]=>
    string(8) "1037be69"
    [424]=>
    string(8) "f946a74b"
    [425]=>
    string(8) "cf850d46"
    [426]=>
    string(8) "3dc6d78e"
    [427]=>
    string(8) "2b7fab9b"
    [428]=>
    string(8) "c3320a32"
    [429]=>
    string(8) "e02014dd"
    [430]=>
    string(8) "fedec36e"
    [431]=>
    string(8) "5690993b"
    [432]=>
    string(8) "65e14b3c"
    [433]=>
    string(8) "fd360b4c"
    [434]=>
    string(8) "3aef6ab5"
    [435]=>
    string(8) "0f1f55ad"
    [436]=>
    string(8) "eda9ec96"
    [437]=>
    string(8) "0f5e6beb"
    [438]=>
    string(8) "810377f7"
    [439]=>
    string(8) "b97f89d0"
    [440]=>
    string(8) "6e885ea1"
    [441]=>
    string(8) "5dfeba1d"
    [442]=>
    string(8) "12522ed7"
    [443]=>
    string(8) "88c7f1e3"
    [444]=>
    string(8) "dfce7192"
    [445]=>
    string(8) "26e75507"
    [446]=>
    string(8) "e7920bea"
    [447]=>
    string(8) "1483f4fd"
    [448]=>
    string(8) "c513401b"
    [449]=>
    string(8) "9c994b31"
    [450]=>
    string(8) "cb3e5e3b"
    [451]=>
    string(8) "c6812a7b"
    [452]=>
    string(8) "51af88c0"
    [453]=>
    string(8) "77a7c353"
    [454]=>
    string(8) "9e51a1c5"
    [455]=>
    string(8) "d8bf25e1"
    [456]=>
    string(8) "cfcf048e"
    [457]=>
    string(8) "05c963ae"
    [458]=>
    string(8) "0b69ee3d"
    [459]=>
    string(8) "5be79c15"
    [460]=>
    string(8) "896488f0"
    [461]=>
    string(8) "0a607a7b"
    [462]=>
    string(8) "ca096027"
    [463]=>
    string(8) "89f2437f"
    [464]=>
    string(8) "09cc6a19"
    [465]=>
    string(8) "355c561b"
    [466]=>
    string(8) "387fcb50"
    [467]=>
    string(8) "9f2efc8b"
    [468]=>
    string(8) "d343cfaa"
    [469]=>
    string(8) "9568b7a7"
    [470]=>
    string(8) "4e4b941a"
    [471]=>
    string(8) "42b967ac"
    [472]=>
    string(8) "b3a5b82b"
    [473]=>
    string(8) "2c4a6afd"
    [474]=>
    string(8) "cf11f11d"
    [475]=>
    string(8) "f0ff6a23"
    [476]=>
    string(8) "57516992"
    [477]=>
    string(8) "90849e44"
    [478]=>
    string(8) "24eaeb1f"
    [479]=>
    string(8) "1f0561fd"
    [480]=>
    string(8) "b234e200"
    [481]=>
    string(8) "e6f02d29"
    [482]=>
    string(8) "b73aadc9"
    [483]=>
    string(8) "900b452e"
    [484]=>
    string(8) "a2645a94"
    [485]=>
    string(8) "3d6191e4"
    [486]=>
    string(8) "ff02a644"
    [487]=>
    string(8) "a11c91c7"
    [488]=>
    string(8) "23f71d1c"
    [489]=>
    string(8) "60e9c07c"
    [490]=>
    string(8) "46dcd0c9"
    [491]=>
    string(8) "e0510c7a"
    [492]=>
    string(8) "1747345e"
    [493]=>
    string(8) "f7a0c68e"
    [494]=>
    string(8) "23f2f9f7"
    [495]=>
    string(8) "feaab41a"
    [496]=>
    string(8) "b4fd92fe"
    [497]=>
    string(8) "e78f064b"
    [498]=>
    string(8) "b4b17019"
    [499]=>
    string(8) "744788fc"
    [500]=>
    string(8) "244ac9ec"
    [501]=>
    string(8) "70cdf737"
    [502]=>
    string(8) "c612954a"
    [503]=>
    string(8) "c33d4c7c"
    [504]=>
    string(8) "13cb8138"
    [505]=>
    string(8) "74a8e64d"
    [506]=>
    string(8) "bfa9f47d"
    [507]=>
    string(8) "4b48c266"
    [508]=>
    string(8) "26664994"
    [509]=>
    string(8) "dfa482a0"
    [510]=>
    string(8) "dfbb5fc1"
    [511]=>
    string(8) "7e618d20"
    [512]=>
    string(8) "516ff582"
    [513]=>
    string(8) "5f67df3c"
    [514]=>
    string(8) "0bbd17bf"
    [515]=>
    string(8) "4079c703"
    [516]=>
    string(8) "de991ed1"
    [517]=>
    string(8) "c393311c"
    [518]=>
    string(8) "a0526844"
    [519]=>
    string(8) "57b02a5b"
    [520]=>
    string(8) "6711237a"
    [521]=>
    string(8) "d0add91f"
    [522]=>
    string(8) "55bdc928"
    [523]=>
    string(8) "c92fda0d"
    [524]=>
    string(8) "dabb4930"
    [525]=>
    string(8) "3839f01f"
    [526]=>
    string(8) "44abccde"
    [527]=>
    string(8) "e705299b"
    [528]=>
    string(8) "8e5b1550"
    [529]=>
    string(8) "0dcd7ad0"
    [530]=>
    string(8) "3f0f54a8"
    [531]=>
    string(8) "bdad66c7"
    [532]=>
    string(8) "36e68692"
    [533]=>
    string(8) "382fa5c5"
    [534]=>
    string(8) "3024b104"
    [535]=>
    string(8) "9c8c0d7a"
    [536]=>
    string(8) "7ce86914"
    [537]=>
    string(8) "39179a2d"
    [538]=>
    string(8) "dd30eeb6"
    [539]=>
    string(8) "80eb6e3d"
    [540]=>
    string(8) "6ee325a5"
    [541]=>
    string(8) "7f921dc8"
    [542]=>
    string(8) "1bd7f2aa"
    [543]=>
    string(8) "32807437"
    [544]=>
    string(8) "f3c5b00d"
    [545]=>
    string(8) "486865a4"
    [546]=>
    string(8) "326e5dcd"
    [547]=>
    string(8) "e8d89224"
    [548]=>
    string(8) "b28802b6"
    [549]=>
    string(8) "688c93d7"
    [550]=>
    string(8) "eccc7e05"
    [551]=>
    string(8) "509ce159"
    [552]=>
    string(8) "46aa8d99"
    [553]=>
    string(8) "5cd55412"
    [554]=>
    string(8) "1b5067fb"
    [555]=>
    string(8) "009ccc35"
    [556]=>
    string(8) "79d89f62"
    [557]=>
    string(8) "713fde60"
    [558]=>
    string(8) "9c22ab26"
    [559]=>
    string(8) "5b2dabdf"
    [560]=>
    string(8) "ac3dc41c"
    [561]=>
    string(8) "ee26ca66"
    [562]=>
    string(8) "0ac68b1f"
    [563]=>
    string(8) "8f600750"
    [564]=>
    string(8) "bfbd3816"
    [565]=>
    string(8) "a4afbe89"
    [566]=>
    string(8) "b2bf1ec4"
    [567]=>
    string(8) "f0b00ca0"
    [568]=>
    string(8) "89b4213a"
    [569]=>
    string(8) "44e09c1a"
    [570]=>
    string(8) "1469cf6f"
    [571]=>
    string(8) "2dbd54dc"
    [572]=>
    string(8) "9a87f77c"
    [573]=>
    string(8) "0fcc742a"
    [574]=>
    string(8) "0b591ae4"
    [575]=>
    string(8) "04cd29b2"
    [576]=>
    string(8) "9aa1288a"
    [577]=>
    string(8) "12674878"
    [578]=>
    string(8) "ba0f8318"
    [579]=>
    string(8) "c3ea0efe"
    [580]=>
    string(8) "64f9662a"
    [581]=>
    string(8) "25e11363"
    [582]=>
    string(8) "3ad379ec"
    [583]=>
    string(8) "62d66a4b"
    [584]=>
    string(8) "96c13ae1"
    [585]=>
    string(8) "21e28cc6"
    [586]=>
    string(8) "73cadb2c"
    [587]=>
    string(8) "04c4e257"
    [588]=>
    string(8) "91f19117"
    [589]=>
    string(8) "2c347faf"
    [590]=>
    string(8) "b4e4d7a0"
    [591]=>
    string(8) "cfaa1333"
    [592]=>
    string(8) "2d7724f9"
    [593]=>
    string(8) "a7cc0f4c"
    [594]=>
    string(8) "f1459b17"
    [595]=>
    string(8) "c6d1aca0"
    [596]=>
    string(8) "8ca43984"
    [597]=>
    string(8) "89afe989"
    [598]=>
    string(8) "6f92e85a"
    [599]=>
    string(8) "9261e032"
    [600]=>
    string(8) "8d416409"
    [601]=>
    string(8) "ff19bd07"
    [602]=>
    string(8) "e17a54e5"
    [603]=>
    string(8) "a87cb202"
    [604]=>
    string(8) "6f321a74"
    [605]=>
    string(8) "d72325c5"
    [606]=>
    string(8) "32a6bc1f"
    [607]=>
    string(8) "0569be9a"
    [608]=>
    string(8) "8c442851"
    [609]=>
    string(8) "db0cd917"
    [610]=>
    string(8) "624be3d6"
    [611]=>
    string(8) "a7d03c06"
    [612]=>
    string(8) "b73e117c"
    [613]=>
    string(8) "9fd2519a"
    [614]=>
    string(8) "eaad7823"
    [615]=>
    string(8) "9a453e62"
    [616]=>
    string(8) "4b4db492"
    [617]=>
    string(8) "de0b0f51"
    [618]=>
    string(8) "acf87169"
    [619]=>
    string(8) "69a6feeb"
    [620]=>
    string(8) "e3134d47"
    [621]=>
    string(8) "dcd57f8e"
    [622]=>
    string(8) "4c9d4a46"
    [623]=>
    string(8) "c67cfef1"
    [624]=>
    int(17)
    [625]=>
    int(0)
  }
}
Random\Engine\PcgOneseq128XslRr64
c00b4653f6e23cfb
object(Random\Engine\PcgOneseq128XslRr64)#@ID2@ (1) {
  ["__states"]=>
  array(2) {
    [0]=>
    string(16) "da7e838858081346"
    [1]=>
    string(16) "a388029fd4aeff83"
  }
}
Random\Engine\Xoshiro256StarStar
7857d0659ea58de6
object(Random\Engine\Xoshiro256StarStar)#@ID3@ (1) {
  ["__states"]=>
  array(4) {
    [0]=>
    string(16) "6c8e76c24a5c5b3b"
    [1]=>
    string(16) "9f7c25616c377d46"
    [2]=>
    string(16) "a82f9abf00f5b5c2"
    [3]=>
    string(16) "bc071609ddf39783"
  }
}
b88e2a0f23720a1d
1f197e9ca7969123
object(Random\Engine\PcgOneseq128XslRr64)#@ID4@ (1) {
  ["__states"]=>
  array(2) {
    [0]=>
    string(16) "7afbdfd5830d8250"
    [1]=>
    string(16) "dfc50b6959b3bafc"
  }
}
object(Random\Engine\Xoshiro256StarStar)#@ID4@ (1) {
  ["__states"]=>
  array(4) {
    [0]=>
    string(16) "0102030405060708"
    [1]=>
    string(16) "0102030405060708"
    [2]=>
    string(16) "0102030405060708"
    [3]=>
    string(16) "0102030405060708"
  }
}
Random\Engine\Mt19937 same
Random\Engine\PcgOneseq128XslRr64 same
Random\Engine\Xoshiro256StarStar same
ValueError: Random\Engine\Mt19937::__construct(): Argument #2 ($mode) must be either MT_RAND_MT19937 or MT_RAND_PHP
ValueError: Random\Engine\PcgOneseq128XslRr64::__construct(): Argument #1 ($seed) must be a 16 byte (128 bit) string
ValueError: Random\Engine\Xoshiro256StarStar::__construct(): Argument #1 ($seed) must not consist entirely of NUL bytes
ValueError: Random\Engine\PcgOneseq128XslRr64::jump(): Argument #1 ($advance) must be greater than or equal to 0
Error: Trying to clone an uncloneable object of class Random\Engine\Secure
object(Random\Engine\Secure)#@ID3@ (0) {
}
Exception: Invalid serialization data for Random\Engine\Xoshiro256StarStar object
Exception: Invalid serialization data for Random\Engine\Mt19937 object
array(2) {
  [0]=>
  string(23) "Random\CryptoSafeEngine"
  [1]=>
  string(13) "Random\Engine"
}
"#.as_bytes(), 0);
}
