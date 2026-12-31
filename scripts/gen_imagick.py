#!/usr/bin/env python3
"""Generate php-rs imagick declarations, FFI bindings, and auto method handlers.

Reads PECL imagick 3.8.1 sources, the reference PHP CLI, and MagickWand headers.
Writes checked-in Rust under crates/php-engine/src/builtins/imagick/.

Usage: scripts/gen_imagick.py /path/to/imagick-3.8.1 /path/to/php-with-imagick
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SRC = Path()
REF = Path()
OUT = ROOT / "crates/php-engine/src/builtins/imagick"

HANDWRITTEN = {
    "Imagick": {
        "__construct",
        "__toString",
        "clone",
        "readImage",
        "readImages",
        "readImageBlob",
        "readImageFile",
        "writeImage",
        "writeImages",
        "writeImageFile",
        "writeImagesFile",
        "pingImage",
        "pingImageBlob",
        "pingImageFile",
        "getImageBlob",
        "getImagesBlob",
        "newImage",
        "newPseudoImage",
        "clear",
        "destroy",
        "rewind",
        "current",
        "key",
        "next",
        "valid",
        "count",
        "thumbnailImage",
        "resizeImage",
        "cropImage",
        "scaleImage",
        "adaptiveResizeImage",
        "getImageGeometry",
        "compositeImage",
        "getImageProfile",
        "setImageProfile",
        "getImageProfiles",
        "removeImageProfile",
        "profileImage",
        "getImageProperty",
        "setImageProperty",
        "getImageProperties",
        "deleteImageProperty",
        "identifyImage",
        "identifyFormat",
        "queryFormats",
        "queryFonts",
        "getVersion",
        "setIteratorIndex",
        "getIteratorIndex",
        "nextImage",
        "previousImage",
        "setFirstIterator",
        "setLastIterator",
        "hasNextImage",
        "hasPreviousImage",
        "addImage",
        "getImage",
        "setImage",
        "coalesceImages",
        "mergeImageLayers",
        "flattenImages",
        "appendImages",
        "compareImages",
        "drawImage",
        "annotateImage",
        "setFont",
        "roundCornersImage",
        "roundCorners",
        "polaroidImage",
        "polaroidWithTextAndMethod",
        "clutImage",
        "clutImageWithInterpolate",
        "haldClutImage",
        "remapImage",
        "orderedDitherImage",
        "affineTransformImage",
        "steganoImage",
        "textureImage",
        "stereoImage",
        "convolveImage",
        "morphology",
        "borderImage",
        "rotateImage",
        "colorizeImage",
        "setImageBackgroundColor",
        "setBackgroundColor",
        "getImageHistogram",
        "averageImages",
        "mosaicImages",
        "deconstructImages",
        "optimizeImageLayers",
        "compareImageLayers",
        "morphImages",
        "montageImage",
        "fxImage",
        "evaluateImage",
        "functionImage",
        "setOption",
        "getOption",
        "setOptions",
        "getQuantumRange",
        "getQuantumDepth",
        "houghLineImage",
        "oilPaintImage",
        "setSamplingFactors",
        "spreadImage",
        "spreadImageWithMethod",
        "getImageLength",
        "getSizeOffset",
        "cropThumbnailImage",
        "getPixelIterator",
        "getPixelRegionIterator",
        "getImageMimeType",
        "removeImage",
        "getImageSize",
        "getImageResolution",
        "getImageFormat",
        "getResolution",
        "getQuantum",
        "getHdriEnabled",
        "queryConfigureOptions",
        "queryConfigureOption",
        "getImagePixelColor",
        "setResourceLimit",
        "getResourceLimit",
        "setRegistry",
        "getRegistry",
        "listRegistry",
        "setProgressMonitor",
        "setImageProgressMonitor",
        "animateImages",
        "subimageMatch",
        "similarityImage",
        "getAntialias",
        "getFont",
        "setImageVirtualPixelMethod",
        "solarizeImage",
        "sepiaToneImage",
        "fromBuiltin",
        "getPackageName",
        "getCopyright",
        "getReleaseDate",
        "getConfigureOptions",
        "getFeatures",
        "queryConfigureOptions",
        "queryConfigureOption",
        "setImageIndex",
        "getImageIndex",
        "getImagePage",
        "getPage",
        "getImageBackgroundColor",
        "getBackgroundColor",
        "normalizeImage",
        "shearImage",
        "queryFontMetrics",
        "setGravity",
        "getSize",
        "getHomeURL",
        "floodfillPaintImage",
        "opaquePaintImage",
        "transparentPaintImage",
        "addNoiseImage",
        "motionBlurImage",
        "frameImage",
        "frameImageWithComposite",
        "tintImage",
        "getImageBorderColor",
        "setImageBorderColor",
        "setImageMatteColor",
        "blackThresholdImage",
        "whiteThresholdImage",
        "setImagePixelColor",
        "getImageMean",
        "getImageRange",
        "getImageKurtosis",
        "smushImages",
        "combineImages",
        "evaluateImages",
        "getImageRegion",
        "autoOrientate",
        "getImageArtifacts",
        "getOptions",
        "getSamplingFactors",
        "colorMatrixImage",
        "compositeImageGravity",
        "distortImage",
        "importImagePixels",
        "inverseFourierTransformImage",
        "setImageMask",
        "getImageMask",
        "separateImageChannel",
        "getImageColormapColor",
        "setImageColormapColor",
        "getImageChannelMean",
        "getImageChannelRange",
        "getImageChannelKurtosis",
        "getImageBluePrimary",
        "getImageRedPrimary",
        "getImageGreenPrimary",
        "getImageWhitePoint",
        "getImageRenderingIntent",
        "getImageDistortion",
        "getImageChannelDistortion",
        "channelFxImage",
        "complexImages",
        "colorThresholdImage",
        "levelImageColors",
        "polynomialImage",
        "previewImages",
        "clipImagePath",
        "clipPathImage",
        "calculateCrop",
        "compareImageChannels",
        "getImageChannelDistortions",
        "exportImagePixels",
        "sparseColorImage",
        "getImageChannelStatistics",
        "borderImageWithComposite",
    },
    "ImagickDraw": {
        "__construct",
        "clone",
        "clear",
        "destroy",
        "setFillColor",
        "setStrokeColor",
        "setTextUnderColor",
        "setFillPatternURL",
        "setStrokePatternURL",
        "pushPattern",
        "getFillColor",
        "getStrokeColor",
        "getTextUnderColor",
        "setFont",
        "getFont",
        "polygon",
        "polyline",
        "bezier",
        "pathCurveToAbs",
        "pathCurveToRel",
        "pathCurveToQuadraticBezierAbsolute",
        "pathCurveToQuadraticBezierRelative",
        "pathCurveToQuadraticBezierSmoothAbsolute",
        "pathCurveToQuadraticBezierSmoothRelative",
        "pathCurveToSmoothAbsolute",
        "pathCurveToSmoothRelative",
        "composite",
        "setStrokeDashArray",
        "getStrokeDashArray",
        "affine",
        "getClipRule",
        "getFillRule",
        "annotation",
        "setFillAlpha",
        "setStrokeAlpha",
        "setResolution",
        "getTextEncoding",
        "getClipPath",
        "getClipUnits",
        "getStrokeLineCap",
        "getStrokeLineJoin",
        "pop",
        "push",
        "getFontResolution",
        "getBorderColor",
        "setBorderColor",
    },
    "ImagickPixel": {
        "__construct",
        "clear",
        "destroy",
        "getColor",
        "getColorAsString",
        "getColorCount",
        "getColorQuantum",
        "getColorValue",
        "getColorValueQuantum",
        "getHSL",
        "getIndex",
        "isPixelSimilar",
        "isPixelSimilarQuantum",
        "isSimilar",
        "setColor",
        "setColorCount",
        "setColorValue",
        "setColorValueQuantum",
        "setHSL",
        "setIndex",
        "setColorValueQuantum",
        "getColorValueQuantum",
        "setColorFromPixel",
    },
    "ImagickPixelIterator": {
        "__construct",
        "clear",
        "destroy",
        "getPixelIterator",
        "getPixelRegionIterator",
        "getCurrentIteratorRow",
        "getIteratorRow",
        "getNextIteratorRow",
        "getPreviousIteratorRow",
        "key",
        "next",
        "rewind",
        "current",
        "newPixelIterator",
        "newPixelRegionIterator",
        "resetIterator",
        "setIteratorFirstRow",
        "setIteratorLastRow",
        "setIteratorRow",
        "syncIterator",
        "valid",
    },
    "ImagickKernel": {
        "addKernel",
        "addUnityKernel",
        "fromBuiltin",
        "fromMatrix",
        "getMatrix",
        "scale",
        "separate",
    },
}

SKIP_C_FUNCS = {
    "magick_attribute",
    "MagickFalse",
    "MagickTrue",
    "MagickBooleanType",
    "MagickWand",
    "MagickRelinquishMemory",
    "MagickGetException",
    "MagickClearException",
    "MagickGetExceptionType",
    "DrawGetException",
    "DrawClearException",
    "PixelGetException",
    "PixelClearException",
    "PixelGetIteratorException",
    "PixelClearIteratorException",
    "DestroyMagickWand",
    "DestroyDrawingWand",
    "DestroyPixelWand",
    "DestroyPixelIterator",
    "NewMagickWand",
    "NewDrawingWand",
    "NewPixelWand",
    "CloneMagickWand",
    "CloneDrawingWand",
    "ClonePixelWand",
}

PHP_DUMP = r"""
function dump_default($p) {
  if (!$p->isDefaultValueAvailable()) return null;
  if ($p->isDefaultValueConstant()) return $p->getDefaultValueConstantName();
  $v = $p->getDefaultValue();
  if ($v === null) return "null";
  if (is_bool($v)) return $v ? "true" : "false";
  if (is_int($v) || is_float($v)) return (string)$v;
  if (is_string($v)) return var_export($v, true);
  if (is_array($v)) return "[]";
  return "null";
}
$classes = ["Imagick","ImagickDraw","ImagickPixel","ImagickPixelIterator","ImagickKernel"];
$out = [];
foreach ($classes as $c) {
  $rc = new ReflectionClass($c);
  $methods = [];
  foreach ($rc->getMethods() as $m) {
    if ($m->getDeclaringClass()->getName() !== $c) continue;
    $params = [];
    foreach ($m->getParameters() as $p) {
      $params[] = [
        "name" => $p->getName(),
        "type" => $p->hasType() ? (string)$p->getType() : null,
        "optional" => $p->isOptional(),
        "nullable" => $p->allowsNull(),
        "byref" => $p->isPassedByReference(),
        "variadic" => $p->isVariadic(),
        "default" => dump_default($p),
      ];
    }
    $methods[] = [
      "name" => $m->getName(),
      "static" => $m->isStatic(),
      "returns" => $m->hasReturnType() ? (string)$m->getReturnType() : null,
      "params" => $params,
    ];
  }
  $consts = [];
  foreach ($rc->getReflectionConstants() as $k) {
    $consts[] = ["name"=>$k->getName(), "value"=>$k->getValue()];
  }
  $out[$c] = [
    "interfaces" => $rc->getInterfaceNames(),
    "methods" => $methods,
    "constants" => $consts,
  ];
}
echo json_encode($out, JSON_UNESCAPED_SLASHES|JSON_UNESCAPED_UNICODE);
"""


def run(cmd, **kw):
    return subprocess.check_output(cmd, text=True, **kw)


def load_api():
    raw = run([str(REF), "-n", "-r", PHP_DUMP])
    return json.loads(raw)


def magick_include_dir() -> Path:
    cflags = run(["pkg-config", "--cflags", "MagickWand"])
    for part in cflags.split():
        if part.startswith("-I"):
            p = Path(part[2:])
            if (p / "MagickWand").is_dir():
                return p / "MagickWand"
            if (p / "wand").is_dir():
                return p / "wand"
    raise SystemExit("MagickWand headers not found via pkg-config")


def parse_headers(include: Path):
    """Parse MagickWand comma-separated extern declarations."""
    funcs = {}
    texts = []
    files = [
        "MagickWand.h",
        "magick-image.h",
        "magick-property.h",
        "magick-wand.h",
        "drawing-wand.h",
        "pixel-wand.h",
        "pixel-iterator.h",
        "deprecate.h",
    ]
    extra = []
    # magick-wand.h may not exist on IM7; MagickWand.h includes the rest.
    decl_re = re.compile(
        r"extern\s+WandExport\s+(?P<ret>[^;]+?)\s+(?P<body>(?:\*?\s*[A-Za-z_][A-Za-z0-9_]*\s*\([^;]*?\)(?:\s*magick_attribute\(\([^)]*\)\))?\s*,\s*)*\*?\s*[A-Za-z_][A-Za-z0-9_]*\s*\([^;]*?\)(?:\s*magick_attribute\(\([^)]*\)\))?)\s*;",
        re.S,
    )
    item_re = re.compile(
        r"(?P<star>\*)?\s*(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*\((?P<args>[^)]*)\)"
    )
    for name in files:
        path = include / name
        if not path.exists():
            continue
        text = path.read_text(errors="ignore")
        texts.append(text)
    for path in extra:
        if path.exists():
            texts.append(path.read_text(errors="ignore"))
    for text in texts:
        text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
        text = re.sub(r"//.*?$", "", text, flags=re.M)
        for m in decl_re.finditer(text):
            ret = " ".join(m.group("ret").split())
            body = m.group("body")
            for item in item_re.finditer(body):
                fname = item.group("name")
                star = bool(item.group("star"))
                args = " ".join(item.group("args").split())
                rty = ret + (" *" if star else "")
                funcs[fname] = {"ret": rty, "args": args, "name": fname}
    shim = ROOT / "crates/php-engine/third_party/imagick/shim_im6_to_im7.h"
    if shim.exists():
        text = shim.read_text(errors="ignore")
        text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
        text = re.sub(r"//.*?$", "", text, flags=re.M)
        for m in re.finditer(
            r"(MagickBooleanType|MagickWand\s*\*|ChannelStatistics\s*\*|size_t|PixelInterpolateMethod|double)\s+\*?\s*([A-Za-z_][A-Za-z0-9_]*)\s*\((.*?)\)\s*;",
            text,
            re.S,
        ):
            ret = " ".join(m.group(1).split())
            fname = m.group(2)
            args = " ".join(m.group(3).split())
            funcs[fname] = {"ret": ret, "args": args, "name": fname}
    return funcs


def c_type_to_rust(ty: str) -> str:
    is_const = "const" in ty
    t = " ".join(ty.replace("const", " ").split())
    ptr = t.endswith("*")
    base = t[:-1].strip() if ptr else t
    mapping = {
        "void": "c_void",
        "char": "c_char",
        "unsigned char": "u8",
        "int": "c_int",
        "unsigned int": "c_uint",
        "long": "c_long",
        "unsigned long": "c_ulong",
        "short": "c_short",
        "double": "c_double",
        "float": "c_float",
        "size_t": "usize",
        "ssize_t": "isize",
        "MagickBooleanType": "c_int",
        "MagickSizeType": "u64",
        "MagickOffsetType": "i64",
        "Quantum": "Quantum",
        "MagickRealType": "c_double",
        "FILE": "libc_FILE",
        "MagickWand": "MagickWand",
        "DrawingWand": "DrawingWand",
        "PixelWand": "PixelWand",
        "PixelIterator": "PixelIterator",
        "KernelInfo": "KernelInfo",
        "ExceptionType": "c_int",
        "ChannelType": "c_int",
        "FilterType": "c_int",
        "CompositeOperator": "c_int",
        "ColorspaceType": "c_int",
        "ImageType": "c_int",
        "InterlaceType": "c_int",
        "EndianType": "c_int",
        "ResolutionType": "c_int",
        "OrientationType": "c_int",
        "DisposeType": "c_int",
        "CompressionType": "c_int",
        "NoiseType": "c_int",
        "GravityType": "c_int",
        "AlignType": "c_int",
        "DecorationType": "c_int",
        "StretchType": "c_int",
        "StyleType": "c_int",
        "LineCap": "c_int",
        "LineJoin": "c_int",
        "FillRule": "c_int",
        "ClipPathUnits": "c_int",
        "PaintMethod": "c_int",
        "VirtualPixelMethod": "c_int",
        "PixelInterpolateMethod": "c_int",
        "DitherMethod": "c_int",
        "AlphaChannelOption": "c_int",
        "MetricType": "c_int",
        "MorphologyMethod": "c_int",
        "KernelInfoType": "c_int",
        "AutoThresholdMethod": "c_int",
        "ComplexOperator": "c_int",
        "SparseColorMethod": "c_int",
        "DistortImageMethod": "c_int",
        "PreviewType": "c_int",
        "RenderingIntent": "c_int",
        "ResourceType": "c_int",
        "RegistryType": "c_int",
        "MagickEvaluateOperator": "c_int",
        "MagickFunction": "c_int",
        "PixelMask": "c_int",
        "StorageType": "c_int",
        "PixelChannel": "c_int",
        "PixelTrait": "c_int",
        "MagickLayerMethod": "c_int",
        "GeometryInfo": "GeometryInfo",
        "PointInfo": "PointInfo",
        "AffineMatrix": "AffineMatrix",
        "ExceptionInfo": "ExceptionInfo",
        "Image": "Image",
        "ImageInfo": "ImageInfo",
        "MontageInfo": "MontageInfo",
        "QuantizeInfo": "QuantizeInfo",
        "DrawInfo": "DrawInfo",
        "TypeMetric": "TypeMetric",
        "PixelInfo": "PixelInfo",
        "CacheView": "CacheView",
        "LinkedListInfo": "LinkedListInfo",
    }
    rust = mapping.get(base, "c_int" if base.endswith("Type") or base.endswith("Method") or base.endswith("Operator") else None)
    if rust is None:
        rust = "c_int"
    if ptr:
        # const is stripped; use *mut for simplicity except char
        if rust == "c_char":
            return "*const c_char" if is_const else "*mut c_char"
        if rust == "u8":
            return "*const u8" if is_const else "*mut u8"
        return f"*mut {rust}"
    return rust


def rust_arg_list(args: str) -> str:
    if not args or args == "void":
        return ""
    parts = []
    for i, raw in enumerate(args.split(",")):
        raw = raw.strip()
        if not raw:
            continue
        # drop argument names if present: "MagickWand *wand" or "const double radius"
        raw = re.sub(r"\bmagick_attribute\(\([^)]*\)\)", "", raw).strip()
        tokens = raw.replace("*", " * ").split()
        # last token is name if it is an identifier and not a type keyword
        type_tokens = tokens
        if tokens and re.match(r"^[A-Za-z_][A-Za-z0-9_]*$", tokens[-1]) and tokens[-1] not in {
            "void",
            "char",
            "int",
            "long",
            "short",
            "double",
            "float",
            "size_t",
            "ssize_t",
            "unsigned",
            "const",
        } and not tokens[-1].endswith("Type") and tokens[-1] not in {
            "MagickWand",
            "DrawingWand",
            "PixelWand",
            "PixelIterator",
            "KernelInfo",
            "Quantum",
            "MagickBooleanType",
            "FILE",
            "ExceptionType",
            "ChannelType",
        }:
            # could still be a type like FilterType; keep if previous is empty? 
            if len(tokens) > 1 and tokens[-1][0].islower():
                type_tokens = tokens[:-1]
        ty = " ".join(type_tokens).replace(" *", "*").replace("* ", "*")
        parts.append(f"a{i}: {c_type_to_rust(ty)}")
    return ", ".join(parts)


def extract_c_methods():
    files = {
        "Imagick": SRC / "imagick_class.c",
        "ImagickDraw": SRC / "imagickdraw_class.c",
        "ImagickPixel": SRC / "imagickpixel_class.c",
        "ImagickPixelIterator": SRC / "imagickpixeliterator_class.c",
        "ImagickKernel": SRC / "imagickkernel_class.c",
    }
    methods = {}
    pat = re.compile(r"PHP_METHOD\((\w+),\s*(\w+)\)\s*\{", re.M)
    for cls, path in files.items():
        src = path.read_text(errors="ignore")
        matches = list(pat.finditer(src))
        for m in matches:
            start = m.end()
            end_mark = src.find("/* }}} */", start)
            next_m = src.find("PHP_METHOD(", start)
            end = len(src)
            if end_mark != -1:
                end = end_mark
            if next_m != -1:
                end = min(end, next_m)
            body = src[start:end]
            body = re.sub(r"/\*.*?\*/", "", body, flags=re.S)
            body = re.sub(r"//.*", "", body)
            methods[(cls, m.group(2))] = body
    return methods


def php_decl(method) -> str:
    params = []
    for p in method["params"]:
        chunk = ""
        if p["byref"]:
            chunk += "&"
        ty = p["type"]
        # Imagick::__construct accepts any filename-like value, including false.
        if method["name"] == "__construct" and p["name"] == "files":
            ty = None
        # PECL solarizeImage takes a numeric threshold; keep floats intact.
        if method["name"] == "solarizeImage" and p["name"] == "threshold":
            ty = "float"
        if ty:
            chunk += ty + " "
        if p["variadic"]:
            chunk += "..."
        chunk += "$" + p["name"]
        if p["default"] is not None:
            chunk += " = " + p["default"]
        params.append(chunk)
    sig = ("public static function " if method["static"] else "public function ") + method["name"]
    sig += "(" + ", ".join(params) + ")"
    if method["returns"]:
        sig += ": " + method["returns"]
    sig += " {}"
    return sig


def rust_handler_name(cls: str, method: str) -> str:
    return f"{cls.lower()}_{method.lower()}"


def classify_auto(cls, method, body, funcs):
    if method["name"] in HANDWRITTEN.get(cls, set()):
        return None
    if not body:
        return None
    calls = re.findall(
        r"\b((?:Magick|Draw|Pixel|NewPixel|Clone)[A-Za-z0-9]+)\s*\(",
        body,
    )
    calls = [c for c in calls if c not in SKIP_C_FUNCS]
    uniq = []
    for c in calls:
        if c not in uniq:
            uniq.append(c)
    if len(uniq) != 1:
        return None
    fname = uniq[0]
    if fname not in funcs:
        return None
    info = funcs[fname]
    # skip methods that allocate or take callbacks / arrays of pixels
    if "PixelWand **" in info["args"] or "..." in info["args"]:
        return None
    if any(x in body for x in ("array_init", "object_init_ex", "php_imagick_file_", "php_imagick_zval_to_pixelwand", "php_imagick_read_file", "php_imagick_write_file")):
        return None
    for p in method["params"]:
        pty = p.get("type") or ""
        if p.get("byref") or any(
            tok in pty
            for tok in ("Imagick", "array", "mixed", "callable", "object", "iterable")
        ):
            return None
    c_params = [p.strip() for p in info["args"].split(",") if p.strip()]
    wand_args = 0
    for p in c_params:
        if any(
            tok in p
            for tok in (
                "MagickWand",
                "DrawingWand",
                "PixelWand",
                "PixelIterator",
                "KernelInfo",
            )
        ):
            wand_args += 1
            continue
        if "*" in p and "char" not in p:
            return None
    if wand_args > 1:
        return None
    ret = method["returns"] or ""
    cret = info["ret"]
    kind = None
    cret_s = cret.replace("const", "").strip()
    getter = method["name"].lower().startswith(("get", "has", "is", "query"))
    if "MagickBooleanType" in cret and ret == "void":
        kind = "void"
    elif "MagickBooleanType" in cret and ret in ("bool", "true", ""):
        kind = "bool_get" if getter else "bool"
    elif cret_s == "void" and ret in ("bool", "void", "true", ""):
        kind = "void_true" if ret != "void" else "void"
    elif cret_s in ("size_t", "unsigned long", "ssize_t", "int", "long", "MagickBooleanType") or cret_s.endswith("Type") or cret_s.endswith("Method") or cret_s.endswith("Operator"):
        if ret == "bool":
            # Some MagickWand setters return the previous enum, not a status.
            kind = "void_true"
        elif ret in ("int", "float", ""):
            kind = "long"
    elif "double" in cret or cret_s == "Quantum":
        if ret in ("float", "int", ""):
            kind = "double"
    elif "char" in cret and "*" in cret:
        if ret in ("string", "?string", ""):
            kind = "string"
    if kind is None:
        return None
    # parse C call args
    m = re.search(rf"{fname}\s*\((.*?)\)\s*;", body, re.S)
    if not m:
        return None
    cargs = [a.strip() for a in m.group(1).split(",") if a.strip()]
    if any(a.startswith("&") or "[" in a for a in cargs):
        return None
    c_params = [p.strip() for p in info["args"].split(",") if p.strip()]
    if len(cargs) != len(c_params):
        return None
    message = re.search(
        r'(?:php_imagick_convert_\w+_exception\s*\([^,"]*|php_imagick_throw_exception\s*\([^,"]*),\s*"([^"\\]*)"',
        body,
    )
    error = message.group(1) if message else f"Unable to {method['name']}"
    return {"error": error, "func": fname, "kind": kind, "cargs": cargs, "info": info, "empty": "IMAGICK_NOT_EMPTY" in body or "IMAGICK_PIXEL_NOT_EMPTY" in body}


def rust_escape(s: str) -> str:
    return s.replace("\\", "\\\\").replace('"', '\\"')


def rust_str_lit(s: str) -> str:
    return '"' + rust_escape(s) + '"'


def const_decl(c) -> str:
    v = c["value"]
    name = c["name"]
    if isinstance(v, bool):
        return f"    public const {name} = {'true' if v else 'false'};"
    if isinstance(v, int):
        return f"    public const int {name} = {v};"
    if isinstance(v, float):
        return f"    public const float {name} = {v};"
    if isinstance(v, str):
        lit = v.replace("\\", "\\\\").replace("'", "\\'")
        return f"    public const string {name} = '{lit}';"
    return f"    public const {name} = 0;"


def emit_ffi(funcs, used) -> str:
    lines = [
        "// @generated by scripts/gen_imagick.py; do not edit.",
        "",
        "#[repr(C)] pub struct MagickWand { _priv: [u8; 0] }",
        "#[repr(C)] pub struct DrawingWand { _priv: [u8; 0] }",
        "#[repr(C)] pub struct PixelWand { _priv: [u8; 0] }",
        "#[repr(C)] pub struct PixelIterator { _priv: [u8; 0] }",
        "#[repr(C)] pub struct KernelInfo { _priv: [u8; 0] }",
        "#[repr(C)] pub struct GeometryInfo { _priv: [u8; 0] }",
        "#[repr(C)] pub struct PointInfo { pub x: c_double, pub y: c_double }",
        "#[repr(C)] pub struct AffineMatrix { _priv: [u8; 0] }",
        "#[repr(C)] pub struct ExceptionInfo { _priv: [u8; 0] }",
        "#[repr(C)] pub struct Image { _priv: [u8; 0] }",
        "#[repr(C)] pub struct ImageInfo { _priv: [u8; 0] }",
        "#[repr(C)] pub struct MontageInfo { _priv: [u8; 0] }",
        "#[repr(C)] pub struct QuantizeInfo { _priv: [u8; 0] }",
        "#[repr(C)] pub struct DrawInfo { _priv: [u8; 0] }",
        "#[repr(C)] pub struct TypeMetric { _priv: [u8; 0] }",
        "#[repr(C)] pub struct PixelInfo { _priv: [u8; 0] }",
        "#[repr(C)] pub struct CacheView { _priv: [u8; 0] }",
        "#[repr(C)] pub struct LinkedListInfo { _priv: [u8; 0] }",
        "#[repr(C)] pub struct libc_FILE { _priv: [u8; 0] }",
        "",
        'unsafe extern "C" {',
        "    pub fn phprs_imagick_genesis();",
        "    pub fn phprs_imagick_terminus();",
        "    pub fn phprs_imagick_is_im7() -> c_int;",
        "    pub fn phprs_imagick_lib_version() -> c_ulong;",
        "    pub fn phprs_imagick_magick_version(version: *mut c_ulong) -> *const c_char;",
        "    pub fn phprs_imagick_copyright() -> *const c_char;",
        "    pub fn phprs_imagick_release_date() -> *const c_char;",
        "    pub fn phprs_imagick_quantum_range() -> *const c_char;",
        "    pub fn phprs_imagick_hdri() -> c_int;",
        "    pub fn phprs_imagick_quantum_depth() -> c_int;",
        "    pub fn phprs_magick_exception(wand: *mut MagickWand, buf: *mut c_char, buf_len: c_ulong) -> c_int;",
        "    pub fn phprs_draw_exception(wand: *mut DrawingWand, buf: *mut c_char, buf_len: c_ulong) -> c_int;",
        "    pub fn phprs_pixel_exception(wand: *mut PixelWand, buf: *mut c_char, buf_len: c_ulong) -> c_int;",
        "    pub fn phprs_pixel_iterator_exception(wand: *mut PixelIterator, buf: *mut c_char, buf_len: c_ulong) -> c_int;",
        "    pub fn phprs_MagickResizeImage(wand: *mut MagickWand, columns: usize, rows: usize, filter: c_int, blur: c_double) -> c_int;",
        "    pub fn phprs_MagickSetImageAlpha(wand: *mut MagickWand, alpha: c_double) -> c_int;",
        "    pub fn phprs_MagickSetImageOpacity(wand: *mut MagickWand, opacity: c_double) -> c_int;",
        "    pub fn phprs_MagickGetImageAlphaChannel(wand: *mut MagickWand) -> c_int;",
        "    pub fn phprs_PixelGetAlpha(wand: *const PixelWand) -> c_double;",
        "    pub fn phprs_PixelSetAlpha(wand: *mut PixelWand, alpha: c_double);",
        "    pub fn phprs_PixelGetOpacity(wand: *const PixelWand) -> c_double;",
        "    pub fn phprs_PixelSetOpacity(wand: *mut PixelWand, opacity: c_double);",
        "    pub fn phprs_dup_and_relinquish(src: *mut c_char) -> *mut c_char;",
        "    pub fn phprs_free(p: *mut c_void);",
        "    pub fn phprs_relinquish(p: *mut c_void);",
        "    pub fn MagickRelinquishMemory(p: *mut c_void) -> *mut c_void;",
        "    pub fn NewMagickWand() -> *mut MagickWand;",
        "    pub fn DestroyMagickWand(wand: *mut MagickWand) -> *mut MagickWand;",
        "    pub fn CloneMagickWand(wand: *const MagickWand) -> *mut MagickWand;",
        "    pub fn ClearMagickWand(wand: *mut MagickWand);",
        "    pub fn NewDrawingWand() -> *mut DrawingWand;",
        "    pub fn DestroyDrawingWand(wand: *mut DrawingWand) -> *mut DrawingWand;",
        "    pub fn CloneDrawingWand(wand: *const DrawingWand) -> *mut DrawingWand;",
        "    pub fn ClearDrawingWand(wand: *mut DrawingWand);",
        "    pub fn NewPixelWand() -> *mut PixelWand;",
        "    pub fn DestroyPixelWand(wand: *mut PixelWand) -> *mut PixelWand;",
        "    pub fn ClonePixelWand(wand: *const PixelWand) -> *mut PixelWand;",
        "    pub fn ClearPixelWand(wand: *mut PixelWand);",
        "    pub fn NewPixelIterator(wand: *mut MagickWand) -> *mut PixelIterator;",
        "    pub fn NewPixelRegionIterator(wand: *mut MagickWand, x: isize, y: isize, columns: usize, rows: usize) -> *mut PixelIterator;",
        "    pub fn DestroyPixelIterator(it: *mut PixelIterator) -> *mut PixelIterator;",
        "    pub fn ClearPixelIterator(it: *mut PixelIterator);",
    ]
    skip = {
        "MagickRelinquishMemory",
        "NewMagickWand",
        "DestroyMagickWand",
        "CloneMagickWand",
        "ClearMagickWand",
        "NewDrawingWand",
        "DestroyDrawingWand",
        "CloneDrawingWand",
        "ClearDrawingWand",
        "NewPixelWand",
        "DestroyPixelWand",
        "ClonePixelWand",
        "ClearPixelWand",
        "NewPixelIterator",
        "NewPixelRegionIterator",
        "DestroyPixelIterator",
        "ClearPixelIterator",
        "magick_attribute",
    }
    for name in sorted(funcs):
        if name in skip or name not in used:
            continue
        info = funcs[name]
        # skip functions with unnamed complex types we cannot map well
        if any(tok in info["args"] for tok in ("...", "va_list")):
            continue
        ret = c_type_to_rust(info["ret"])
        args = rust_arg_list(info["args"])
        # Quantum's ABI depends on the ImageMagick build; use a shim wrapper.
        if "Quantum" in ret + args:
            raise SystemExit(f"{name} passes Quantum directly; wrap it in imagick_shim.c")
        if ret == "c_void" and "*" not in info["ret"]:
            lines.append(f"    pub fn {name}({args});")
        else:
            lines.append(f"    pub fn {name}({args}) -> {ret};")
    lines.append("}")
    lines.append("")
    return "\n".join(lines)


def emit_generated(api, cmethods, funcs):
    auto = {}
    unimplemented = defaultdict(list)
    auto_ok = defaultdict(list)
    for cls, data in api.items():
        for method in data["methods"]:
            body = cmethods.get((cls, method["name"])) or cmethods.get((cls, method["name"][0].upper() + method["name"][1:]))
            # C uses the PHP method name as declared
            if body is None:
                # try case-insensitive
                for (c, n), b in cmethods.items():
                    if c == cls and n.lower() == method["name"].lower():
                        body = b
                        break
            info = classify_auto(cls, method, body, funcs)
            if info:
                auto[(cls, method["name"])] = info
                auto_ok[cls].append(method["name"])
            elif method["name"] not in HANDWRITTEN.get(cls, set()):
                unimplemented[cls].append(method["name"])

    # declarations
    class_blocks = []
    handler_blocks = []
    method_fns = []

    def handler_path(cls, name):
        key = (cls, name)
        if name in HANDWRITTEN.get(cls, set()):
            return f"methods::{rust_handler_name(cls, name)}"
        if (cls, name) in auto:
            return f"auto_{rust_handler_name(cls, name)}"
        return rust_handler_name(cls, name)

    # exception classes
    for ex in [
        "ImagickException",
        "ImagickDrawException",
        "ImagickPixelException",
        "ImagickPixelIteratorException",
        "ImagickKernelException",
    ]:
        class_blocks.append(
            f'''    class_def!(
        "{ex}",
        "{ex.lower()}",
        "class {ex} extends Exception {{}}",
        create: None,
        clone: None,
        no_new: false,
        no_clone: false,
        methods: []
    ),'''
        )

    iface = {
        "Imagick": " implements \\Iterator, \\Countable, \\Stringable",
        "ImagickPixelIterator": " implements \\Iterator",
    }
    create = {
        "Imagick": "Some(wand::create_imagick)",
        "ImagickDraw": "Some(wand::create_draw)",
        "ImagickPixel": "Some(wand::create_pixel)",
        "ImagickPixelIterator": "Some(wand::create_pixel_iterator)",
        "ImagickKernel": "Some(wand::create_kernel)",
    }
    clone = {
        "Imagick": "Some(wand::clone_imagick)",
        "ImagickDraw": "Some(wand::clone_draw)",
        "ImagickPixel": "Some(wand::clone_pixel)",
        "ImagickPixelIterator": "None",
        "ImagickKernel": "Some(wand::clone_kernel)",
    }
    no_clone = {
        "Imagick": "false",
        "ImagickDraw": "false",
        "ImagickPixel": "false",
        "ImagickPixelIterator": "true",
        "ImagickKernel": "false",
    }
    no_new = {
        "Imagick": "false",
        "ImagickDraw": "false",
        "ImagickPixel": "false",
        "ImagickPixelIterator": "false",
        "ImagickKernel": "true",
    }

    for cls, data in api.items():
        lines = [f"class {cls}{iface.get(cls, '')} {{"]
        for c in data["constants"]:
            lines.append(const_decl(c))
        for m in data["methods"]:
            lines.append("    " + php_decl(m))
        lines.append("}")
        decl = "\n".join(lines)
        methods = []
        for m in data["methods"]:
            methods.append(f'            "{m["name"].lower()}" => {handler_path(cls, m["name"])}')
        class_blocks.append(
            f'''    class_def!(
        "{cls}",
        "{cls.lower()}",
        {json.dumps(decl)},
        create: {create[cls]},
        clone: {clone[cls]},
        no_new: {no_new[cls]},
        no_clone: {no_clone[cls]},
        methods: [
{",\n".join(methods)}
        ]
    ),'''
        )

    # auto handlers
    for (cls, name), info in sorted(auto.items()):
        method = next(m for m in api[cls]["methods"] if m["name"] == name)
        fn = "auto_" + rust_handler_name(cls, name)
        method_fns.append(emit_auto_fn(cls, method, info, fn))

    # unimplemented stubs that call methods::unimplemented
    for cls, names in unimplemented.items():
        for name in names:
            fn = rust_handler_name(cls, name)
            method_fns.append(
                f"pub(super) fn {fn}(vm: &mut Vm, _args: &mut CallArgs) -> Zval {{\n"
                f'    methods::unimplemented(vm, "{cls}", "{name}")\n'
                f"}}\n"
            )

    out = []
    out.append("// @generated by scripts/gen_imagick.py; do not edit.")
    out.append("#![allow(dead_code, unused_imports, unused_variables, unused_mut, clippy::too_many_arguments, clippy::collapsible_if, unsafe_code)]")
    out.append("")
    out.append("use crate::args::Arguments as CallArgs;")
    out.append("use crate::extension::{ClassDefinition, NativeClassHandlers};")
    out.append("use crate::vm::Vm;")
    out.append("use crate::zval::Zval;")
    out.append("")
    out.append("use super::methods;")
    out.append("use super::wand;")
    out.append("use super::ffi;")
    out.append("")
    out.append("macro_rules! class_def {")
    out.append('    ($name:literal, $lc:literal, $decl:literal, create: $create:expr, clone: $clone:expr, no_new: $no_new:expr, no_clone: $no_clone:expr, methods: [$($m:literal => $h:expr),* $(,)?]) => {{')
    out.append("        static H: NativeClassHandlers = NativeClassHandlers {")
    out.append("            create: $create,")
    out.append("            no_new: $no_new,")
    out.append("            no_clone: $no_clone,")
    out.append("            ..NativeClassHandlers::new($lc, &[$(($m, $h)),*])")
    out.append("        };")
    out.append("        ClassDefinition {")
    out.append("            name: $name,")
    out.append("            declaration: $decl,")
    out.append("            handlers: &H,")
    out.append("            clone: $clone,")
    out.append("        }")
    out.append("    }};")
    out.append("}")
    out.append("")
    out.append("pub(super) static CLASSES: &[ClassDefinition] = &[")
    out.extend(class_blocks)
    out.append("];")
    out.append("")
    out.append("pub(super) const IMAGICK_CLASS: &NativeClassHandlers = CLASSES[5].handlers;")
    out.append("")
    out.extend(method_fns)
    out.append("")
    # coverage comment
    out.append("// Auto-bound methods:")
    for cls, names in auto_ok.items():
        out.append(f"// {cls}: {len(names)}")
    out.append("// Unimplemented stubs:")
    for cls, names in unimplemented.items():
        out.append(f"// {cls}: {len(names)} {', '.join(names)}")
    return "\n".join(out) + "\n"


def emit_auto_fn(cls, method, info, fn) -> str:
    lines = [f"fn {fn}(vm: &mut Vm, args: &mut CallArgs) -> Zval {{"]
    wand_ty = {
        "Imagick": "wand::imagick_wand",
        "ImagickDraw": "wand::draw_wand",
        "ImagickPixel": "wand::pixel_wand",
        "ImagickPixelIterator": "wand::iterator_wand",
        "ImagickKernel": "wand::kernel_ptr",
    }[cls]
    if method["static"]:
        lines.append("    let _ = args;")
    else:
        empty = "true" if info["empty"] else "false"
        lines.append(f"    let Some(this_wand) = {wand_ty}(vm, {empty}) else {{ return Zval::Null; }};")

    # Map C arguments to Rust expressions by matching C locals to PHP params.
    rust_args = []
    php_index = {p["name"].lower().replace("_", ""): i for i, p in enumerate(method["params"])}
    loaded = set()
    c_params = [p.strip() for p in info["info"]["args"].split(",") if p.strip()]

    def load_php(php_i):
        if php_i in loaded:
            return
        loaded.add(php_i)
        php_param = method["params"][php_i]
        pty = php_param.get("type") or ""
        if "string" in pty:
            lines.append(f"    let s{php_i} = crate::builtins::ext_kit::str_arg(args, {php_i});")
            lines.append(f"    let Ok(c{php_i}) = std::ffi::CString::new(s{php_i}.as_bytes()) else {{")
            lines.append(
                f'        return methods::throw_class(vm, "{exc_for(cls)}", "Invalid string argument", {exc_code(cls)});'
            )
            lines.append("    };")
        elif "bool" in pty:
            default = "true" if php_param.get("default") == "true" else "false"
            lines.append(
                f"    let p{php_i} = crate::builtins::ext_kit::bool_arg(vm, args, {php_i}, {default}) as i32;"
            )
        elif "float" in pty:
            lines.append(
                f"    let p{php_i} = crate::builtins::ext_kit::float_arg(args, {php_i}, 0.0);"
            )
        else:
            default = "0"
            d = php_param.get("default")
            if d and str(d).lstrip("-").replace(".", "", 1).isdigit():
                default = str(int(float(d))) if "." in str(d) else str(d)
            elif d and "CHANNEL_DEFAULT" in str(d):
                default = "134217727"
            elif d and "CHANNEL_ALL" in str(d):
                default = "134217727"
            lines.append(
                f"    let p{php_i} = crate::builtins::ext_kit::int_arg(args, {php_i}, {default});"
            )

    seq = 0
    for i, carg in enumerate(info["cargs"]):
        cl = carg.lower()
        if any(tok in cl for tok in ("magick_wand", "drawing_wand", "pixel_iterator")) or (
            "pixel_wand" in cl and "intern" in cl
        ):
            rust_args.append("this_wand")
            continue
        key = re.sub(r"[^a-z0-9]", "", carg.lower())
        php_i = php_index.get(key)
        if php_i is None:
            # fallback: next unused PHP argument
            while seq < len(method["params"]) and seq in loaded:
                seq += 1
            php_i = seq if seq < len(method["params"]) else None
            seq += 1
        if php_i is None:
            rust_args.append("0")
            continue
        load_php(php_i)
        pty = method["params"][php_i].get("type") or ""
        cty = c_params[i] if i < len(c_params) else ""
        if "string" in pty or "char" in cty:
            rust_args.append(f"c{php_i}.as_ptr() as _")
        elif "float" in pty:
            rust_args.append(f"p{php_i}")
        else:
            rust_args.append(f"p{php_i} as _")

    call = f"unsafe {{ ffi::{info['func']}({', '.join(rust_args)}) }}"
    if info["kind"] == "bool":
        lines.append(f"    let status = {call};")
        if method["static"]:
            lines.append("    Zval::Bool(status != 0)")
        else:
            lines.append(
                f'    methods::bool_status_{wand_kind(cls)}(vm, this_wand, status, "{info["error"]}")'
            )
    elif info["kind"] == "bool_get":
        lines.append(f"    Zval::Bool({call} != 0)")
    elif info["kind"] == "void_true":
        lines.append(f"    {call};")
        lines.append("    Zval::Bool(true)")
    elif info["kind"] == "void":
        if "MagickBooleanType" in info["info"]["ret"]:
            lines.append(f"    let status = {call};")
            lines.append("    if status == 0 {")
            lines.append(
                f'        return methods::wand_fail(vm, this_wand, "{info["error"]}");'
            )
            lines.append("    }")
        else:
            lines.append(f"    {call};")
        lines.append("    Zval::Null")
    elif info["kind"] == "long":
        lines.append(f"    Zval::Long({call} as i64)")
    elif info["kind"] == "double":
        lines.append(f"    Zval::Double({call} as f64)")
    elif info["kind"] == "string":
        lines.append(f"    let ptr = {call};")
        if (method["returns"] or "").startswith("?"):
            lines.append("    methods::optional_magick_string(ptr)")
        else:
            lines.append("    methods::owned_magick_string(vm, ptr)")
    else:
        lines.append("    Zval::Null")
    lines.append("}")
    lines.append("")
    return "\n".join(lines)


def wand_kind(cls):
    return {
        "Imagick": "imagick",
        "ImagickDraw": "draw",
        "ImagickPixel": "pixel",
        "ImagickPixelIterator": "iterator",
        "ImagickKernel": "imagick",
    }[cls]


def exc_for(cls):
    return {
        "Imagick": "ImagickException",
        "ImagickDraw": "ImagickDrawException",
        "ImagickPixel": "ImagickPixelException",
        "ImagickPixelIterator": "ImagickPixelIteratorException",
        "ImagickKernel": "ImagickKernelException",
    }[cls]


def exc_code(cls):
    return {
        "Imagick": 1,
        "ImagickDraw": 2,
        "ImagickPixelIterator": 3,
        "ImagickPixel": 4,
        "ImagickKernel": 5,
    }[cls]


def main():
    global SRC, REF
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("source", type=Path, help="PECL imagick 3.8.1 source tree")
    parser.add_argument("php", type=Path, help="PHP CLI with imagick enabled")
    opts = parser.parse_args()
    SRC, REF = opts.source, opts.php
    if not SRC.is_dir():
        raise SystemExit(f"missing {SRC}")
    OUT.mkdir(parents=True, exist_ok=True)
    api = load_api()
    include = magick_include_dir()
    funcs = parse_headers(include)
    cmethods = extract_c_methods()
    generated = emit_generated(api, cmethods, funcs)
    # Declare only the entry points the module calls.
    sources = [generated] + [
        path.read_text()
        for path in sorted(OUT.glob("*.rs"))
        if not path.name.startswith("generated")
    ]
    used = set(re.findall(r"\b[A-Za-z_]\w*\b", "\n".join(sources)))
    (OUT / "generated_ffi.rs").write_text(emit_ffi(funcs, used))
    (OUT / "generated.rs").write_text(generated)
    subprocess.run(
        ["rustfmt", "--edition", "2024", str(OUT / "generated.rs"), str(OUT / "generated_ffi.rs")],
        check=True,
    )
    print(f"parsed {len(funcs)} MagickWand functions")
    print(f"wrote {OUT / 'generated.rs'} and generated_ffi.rs")


if __name__ == "__main__":
    main()
