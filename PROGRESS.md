# GD Extension Implementation Progress

## Slice 1: Setup, GdImage/GdFont class entries, constants, image creation and info
- [x] Vendor stubs (`crates/php-engine/stubs/ext_gd_gd.stub.php`)
- [x] Link `libgd.3.dylib` via `crates/php-engine/build.rs`
- [x] Generate stub constants via `scripts/gen_stub_constants.php` into `stub_consts.rs`
- [x] Register `GdImage` and `GdFont` classes in `classes.rs`
- [x] Wire `gd` extension module into `builtins/mod.rs` and `builtins/errfuncs.rs`
- [x] Implement core creation & info functions in `crates/php-engine/src/builtins/gd.rs`:
  - `imagecreate`, `imagecreatetruecolor`, `imagesx`, `imagesy`, `imageistruecolor`
  - `imagetypes`, `imagecolorallocate`, `imagecolorallocatealpha`, `imagecolordeallocate`
  - `imagecolorresolve`, `imagecolorresolvealpha`, `imagecolorclosest`, `imagecolorclosestalpha`
  - `imagecolorclosesthwb`, `imagecolorexact`, `imagecolorexactalpha`, `imagecolorat`
  - `imagecolorsforindex`, `imagecolorset`, `imagecolorstotal`, `imagecolortransparent`
  - `imageinterlace`, `imagealphablending`, `imagesavealpha`, `imageantialias`
  - `imageresolution`, `imagepalettecopy`, `imagetruecolortopalette`, `imagepalettetotruecolor`
  - `imagegammacorrect`, `imagedestroy`, `gd_info`
- [x] Differential tests: `tests/cases/gd/creation_and_info.php`

## Slice 2: Drawing & Styles
- [x] Drawing functions: `imagesetpixel`, `imageline`, `imagedashedline`, `imagerectangle`, `imagefilledrectangle`, `imagepolygon`, `imagefilledpolygon`, `imageopenpolygon`, `imageellipse`, `imagefilledellipse`, `imagearc`, `imagefilledarc`, `imagefill`, `imagefilltoborder`
- [x] Styles and brushes: `imagesetstyle`, `imagesetbrush`, `imagesettile`, `imagesetthickness`, `imagesetclip`, `imagegetclip`, `imagecolormatch`, `imagelayereffect`
- [x] Differential tests: `tests/cases/gd/drawing.php`

## Slice 3: Codecs
- [ ] Encoders & decoders: PNG, JPEG, GIF, WebP, AVIF, BMP, TGA, WBMP, XBM, GD, GD2
- [ ] Stream & file support
- [ ] Differential tests: `tests/cases/gd/codecs.php`

## Slice 4: Transforms & Filters
- [ ] Transforms: `imagecopy`, `imagecopyresized`, `imagecopyresampled`, `imagecopymerge`, `imagecopymergegray`, `imagecrop`, `imagecropauto`, `imagescale`, `imagerotate`, `imageflip`
- [ ] Filters: `imagefilter`, `imageconvolution`, `imageaffine`, `imageaffinematrixget`, `imageaffinematrixconcat`
- [ ] Differential tests: `tests/cases/gd/transforms_and_filters.php`

## Slice 5: Text, Font & Imagesize
- [ ] Text & font: `imagestring`, `imagestringup`, `imagechar`, `imagecharup`, `imagefontwidth`, `imagefontheight`, `imageloadfont`, FreeType (`imagettftext`, `imagettfbbox`, `imagefttext`, `imageftbbox`)
- [ ] Info: `getimagesize`, `getimagesizefromstring`, `image_type_to_mime_type`, `image_type_to_extension`
- [ ] PHPT suite verification & edge cases
