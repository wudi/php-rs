//! ext/exif: `exif_read_data`, `exif_thumbnail`, `exif_tagname` and
//! `exif_imagetype`, ported from ext/exif/exif.c.
//!
//! The section/tag bookkeeping and the output array layout follow the C code
//! exactly: the same sections in the same order, the same `COMPUTED` fields and
//! the same warning text. Numeric tag values keep C's types (`unsigned`,
//! `int`, `float`, `double`) because the output formatting depends on them.

#![forbid(unsafe_code)]

use crate::args::Arguments as CallArgs;

use super::arg;
use super::string::php_sprintf;
use crate::array::{ArraySnapshot, Key, ZArray};
use crate::resource::{Stream, StreamBorrow, StreamData};
use crate::vm::Vm;
use crate::vm::errors::E;
use crate::zval::{ZStr, Zval};

// =====================================================================================
// Tag tables (ext/exif/exif.c, tag_table_*). Each ends with TAG_TABLE_END.
// =====================================================================================

pub const TAG_TABLE_IFD: &[(u16, &str)] = &[
    (0x000B, "ACDComment"),
    (0x00FE, "NewSubFile"),
    (0x00FF, "SubFile"),
    (0x0100, "ImageWidth"),
    (0x0101, "ImageLength"),
    (0x0102, "BitsPerSample"),
    (0x0103, "Compression"),
    (0x0106, "PhotometricInterpretation"),
    (0x010A, "FillOrder"),
    (0x010D, "DocumentName"),
    (0x010E, "ImageDescription"),
    (0x010F, "Make"),
    (0x0110, "Model"),
    (0x0111, "StripOffsets"),
    (0x0112, "Orientation"),
    (0x0115, "SamplesPerPixel"),
    (0x0116, "RowsPerStrip"),
    (0x0117, "StripByteCounts"),
    (0x0118, "MinSampleValue"),
    (0x0119, "MaxSampleValue"),
    (0x011A, "XResolution"),
    (0x011B, "YResolution"),
    (0x011C, "PlanarConfiguration"),
    (0x011D, "PageName"),
    (0x011E, "XPosition"),
    (0x011F, "YPosition"),
    (0x0120, "FreeOffsets"),
    (0x0121, "FreeByteCounts"),
    (0x0122, "GrayResponseUnit"),
    (0x0123, "GrayResponseCurve"),
    (0x0124, "T4Options"),
    (0x0125, "T6Options"),
    (0x0128, "ResolutionUnit"),
    (0x0129, "PageNumber"),
    (0x012D, "TransferFunction"),
    (0x0131, "Software"),
    (0x0132, "DateTime"),
    (0x013B, "Artist"),
    (0x013C, "HostComputer"),
    (0x013D, "Predictor"),
    (0x013E, "WhitePoint"),
    (0x013F, "PrimaryChromaticities"),
    (0x0140, "ColorMap"),
    (0x0141, "HalfToneHints"),
    (0x0142, "TileWidth"),
    (0x0143, "TileLength"),
    (0x0144, "TileOffsets"),
    (0x0145, "TileByteCounts"),
    (0x014A, "SubIFD"),
    (0x014C, "InkSet"),
    (0x014D, "InkNames"),
    (0x014E, "NumberOfInks"),
    (0x0150, "DotRange"),
    (0x0151, "TargetPrinter"),
    (0x0152, "ExtraSample"),
    (0x0153, "SampleFormat"),
    (0x0154, "SMinSampleValue"),
    (0x0155, "SMaxSampleValue"),
    (0x0156, "TransferRange"),
    (0x0157, "ClipPath"),
    (0x0158, "XClipPathUnits"),
    (0x0159, "YClipPathUnits"),
    (0x015A, "Indexed"),
    (0x015B, "JPEGTables"),
    (0x015F, "OPIProxy"),
    (0x0200, "JPEGProc"),
    (0x0201, "JPEGInterchangeFormat"),
    (0x0202, "JPEGInterchangeFormatLength"),
    (0x0203, "JPEGRestartInterval"),
    (0x0205, "JPEGLosslessPredictors"),
    (0x0206, "JPEGPointTransforms"),
    (0x0207, "JPEGQTables"),
    (0x0208, "JPEGDCTables"),
    (0x0209, "JPEGACTables"),
    (0x0211, "YCbCrCoefficients"),
    (0x0212, "YCbCrSubSampling"),
    (0x0213, "YCbCrPositioning"),
    (0x0214, "ReferenceBlackWhite"),
    (0x02BC, "ExtensibleMetadataPlatform"),
    (0x0301, "Gamma"),
    (0x0302, "ICCProfileDescriptor"),
    (0x0303, "SRGBRenderingIntent"),
    (0x0320, "ImageTitle"),
    (0x5001, "ResolutionXUnit"),
    (0x5002, "ResolutionYUnit"),
    (0x5003, "ResolutionXLengthUnit"),
    (0x5004, "ResolutionYLengthUnit"),
    (0x5005, "PrintFlags"),
    (0x5006, "PrintFlagsVersion"),
    (0x5007, "PrintFlagsCrop"),
    (0x5008, "PrintFlagsBleedWidth"),
    (0x5009, "PrintFlagsBleedWidthScale"),
    (0x500A, "HalftoneLPI"),
    (0x500B, "HalftoneLPIUnit"),
    (0x500C, "HalftoneDegree"),
    (0x500D, "HalftoneShape"),
    (0x500E, "HalftoneMisc"),
    (0x500F, "HalftoneScreen"),
    (0x5010, "JPEGQuality"),
    (0x5011, "GridSize"),
    (0x5012, "ThumbnailFormat"),
    (0x5013, "ThumbnailWidth"),
    (0x5014, "ThumbnailHeight"),
    (0x5015, "ThumbnailColorDepth"),
    (0x5016, "ThumbnailPlanes"),
    (0x5017, "ThumbnailRawBytes"),
    (0x5018, "ThumbnailSize"),
    (0x5019, "ThumbnailCompressedSize"),
    (0x501A, "ColorTransferFunction"),
    (0x501B, "ThumbnailData"),
    (0x5020, "ThumbnailImageWidth"),
    (0x5021, "ThumbnailImageHeight"),
    (0x5022, "ThumbnailBitsPerSample"),
    (0x5023, "ThumbnailCompression"),
    (0x5024, "ThumbnailPhotometricInterp"),
    (0x5025, "ThumbnailImageDescription"),
    (0x5026, "ThumbnailEquipMake"),
    (0x5027, "ThumbnailEquipModel"),
    (0x5028, "ThumbnailStripOffsets"),
    (0x5029, "ThumbnailOrientation"),
    (0x502A, "ThumbnailSamplesPerPixel"),
    (0x502B, "ThumbnailRowsPerStrip"),
    (0x502C, "ThumbnailStripBytesCount"),
    (0x502D, "ThumbnailResolutionX"),
    (0x502E, "ThumbnailResolutionY"),
    (0x502F, "ThumbnailPlanarConfig"),
    (0x5030, "ThumbnailResolutionUnit"),
    (0x5031, "ThumbnailTransferFunction"),
    (0x5032, "ThumbnailSoftwareUsed"),
    (0x5033, "ThumbnailDateTime"),
    (0x5034, "ThumbnailArtist"),
    (0x5035, "ThumbnailWhitePoint"),
    (0x5036, "ThumbnailPrimaryChromaticities"),
    (0x5037, "ThumbnailYCbCrCoefficients"),
    (0x5038, "ThumbnailYCbCrSubsampling"),
    (0x5039, "ThumbnailYCbCrPositioning"),
    (0x503A, "ThumbnailRefBlackWhite"),
    (0x503B, "ThumbnailCopyRight"),
    (0x5090, "LuminanceTable"),
    (0x5091, "ChrominanceTable"),
    (0x5100, "FrameDelay"),
    (0x5101, "LoopCount"),
    (0x5110, "PixelUnit"),
    (0x5111, "PixelPerUnitX"),
    (0x5112, "PixelPerUnitY"),
    (0x5113, "PaletteHistogram"),
    (0x1000, "RelatedImageFileFormat"),
    (0x800D, "ImageID"),
    (0x80E3, "Matteing"),
    (0x80E4, "DataType"),
    (0x80E5, "ImageDepth"),
    (0x80E6, "TileDepth"),
    (0x828D, "CFARepeatPatternDim"),
    (0x828E, "CFAPattern"),
    (0x828F, "BatteryLevel"),
    (0x8298, "Copyright"),
    (0x829A, "ExposureTime"),
    (0x829D, "FNumber"),
    (0x83BB, "IPTC/NAA"),
    (0x84E3, "IT8RasterPadding"),
    (0x84E5, "IT8ColorTable"),
    (0x8649, "ImageResourceInformation"),
    (0x8769, "Exif_IFD_Pointer"),
    (0x8773, "ICC_Profile"),
    (0x8822, "ExposureProgram"),
    (0x8824, "SpectralSensitivity"),
    (0x8825, "GPS_IFD_Pointer"),
    (0x8827, "ISOSpeedRatings"),
    (0x8828, "OECF"),
    (0x9000, "ExifVersion"),
    (0x9003, "DateTimeOriginal"),
    (0x9004, "DateTimeDigitized"),
    (0x9010, "OffsetTime"),
    (0x9011, "OffsetTimeOriginal"),
    (0x9012, "OffsetTimeDigitized"),
    (0x9101, "ComponentsConfiguration"),
    (0x9102, "CompressedBitsPerPixel"),
    (0x9201, "ShutterSpeedValue"),
    (0x9202, "ApertureValue"),
    (0x9203, "BrightnessValue"),
    (0x9204, "ExposureBiasValue"),
    (0x9205, "MaxApertureValue"),
    (0x9206, "SubjectDistance"),
    (0x9207, "MeteringMode"),
    (0x9208, "LightSource"),
    (0x9209, "Flash"),
    (0x920A, "FocalLength"),
    (0x920B, "FlashEnergy"),
    (0x920C, "SpatialFrequencyResponse"),
    (0x920D, "Noise"),
    (0x920E, "FocalPlaneXResolution"),
    (0x920F, "FocalPlaneYResolution"),
    (0x9210, "FocalPlaneResolutionUnit"),
    (0x9211, "ImageNumber"),
    (0x9212, "SecurityClassification"),
    (0x9213, "ImageHistory"),
    (0x9214, "SubjectLocation"),
    (0x9215, "ExposureIndex"),
    (0x9216, "TIFF/EPStandardID"),
    (0x9217, "SensingMethod"),
    (0x923F, "StoNits"),
    (0x927C, "MakerNote"),
    (0x9286, "UserComment"),
    (0x9290, "SubSecTime"),
    (0x9291, "SubSecTimeOriginal"),
    (0x9292, "SubSecTimeDigitized"),
    (0x935C, "ImageSourceData"),
    (0x9C9B, "Title"),
    (0x9C9C, "Comments"),
    (0x9C9D, "Author"),
    (0x9C9E, "Keywords"),
    (0x9C9F, "Subject"),
    (0xA000, "FlashPixVersion"),
    (0xA001, "ColorSpace"),
    (0xA002, "ExifImageWidth"),
    (0xA003, "ExifImageLength"),
    (0xA004, "RelatedSoundFile"),
    (0xA005, "InteroperabilityOffset"),
    (0xA20B, "FlashEnergy"),
    (0xA20C, "SpatialFrequencyResponse"),
    (0xA20D, "Noise"),
    (0xA20E, "FocalPlaneXResolution"),
    (0xA20F, "FocalPlaneYResolution"),
    (0xA210, "FocalPlaneResolutionUnit"),
    (0xA211, "ImageNumber"),
    (0xA212, "SecurityClassification"),
    (0xA213, "ImageHistory"),
    (0xA214, "SubjectLocation"),
    (0xA215, "ExposureIndex"),
    (0xA216, "TIFF/EPStandardID"),
    (0xA217, "SensingMethod"),
    (0xA300, "FileSource"),
    (0xA301, "SceneType"),
    (0xA302, "CFAPattern"),
    (0xA401, "CustomRendered"),
    (0xA402, "ExposureMode"),
    (0xA403, "WhiteBalance"),
    (0xA404, "DigitalZoomRatio"),
    (0xA405, "FocalLengthIn35mmFilm"),
    (0xA406, "SceneCaptureType"),
    (0xA407, "GainControl"),
    (0xA408, "Contrast"),
    (0xA409, "Saturation"),
    (0xA40A, "Sharpness"),
    (0xA40B, "DeviceSettingDescription"),
    (0xA40C, "SubjectDistanceRange"),
    (0xA420, "ImageUniqueID"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_GPS: &[(u16, &str)] = &[
    (0x0000, "GPSVersion"),
    (0x0001, "GPSLatitudeRef"),
    (0x0002, "GPSLatitude"),
    (0x0003, "GPSLongitudeRef"),
    (0x0004, "GPSLongitude"),
    (0x0005, "GPSAltitudeRef"),
    (0x0006, "GPSAltitude"),
    (0x0007, "GPSTimeStamp"),
    (0x0008, "GPSSatellites"),
    (0x0009, "GPSStatus"),
    (0x000A, "GPSMeasureMode"),
    (0x000B, "GPSDOP"),
    (0x000C, "GPSSpeedRef"),
    (0x000D, "GPSSpeed"),
    (0x000E, "GPSTrackRef"),
    (0x000F, "GPSTrack"),
    (0x0010, "GPSImgDirectionRef"),
    (0x0011, "GPSImgDirection"),
    (0x0012, "GPSMapDatum"),
    (0x0013, "GPSDestLatitudeRef"),
    (0x0014, "GPSDestLatitude"),
    (0x0015, "GPSDestLongitudeRef"),
    (0x0016, "GPSDestLongitude"),
    (0x0017, "GPSDestBearingRef"),
    (0x0018, "GPSDestBearing"),
    (0x0019, "GPSDestDistanceRef"),
    (0x001A, "GPSDestDistance"),
    (0x001B, "GPSProcessingMode"),
    (0x001C, "GPSAreaInformation"),
    (0x001D, "GPSDateStamp"),
    (0x001E, "GPSDifferential"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_IOP: &[(u16, &str)] = &[
    (0x0001, "InterOperabilityIndex"),
    (0x0002, "InterOperabilityVersion"),
    (0x1000, "RelatedFileFormat"),
    (0x1001, "RelatedImageWidth"),
    (0x1002, "RelatedImageHeight"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_CANON: &[(u16, &str)] = &[
    (0x0001, "ModeArray"),
    (0x0004, "ImageInfo"),
    (0x0006, "ImageType"),
    (0x0007, "FirmwareVersion"),
    (0x0008, "ImageNumber"),
    (0x0009, "OwnerName"),
    (0x000C, "Camera"),
    (0x000F, "CustomFunctions"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_CASIO: &[(u16, &str)] = &[
    (0x0001, "RecordingMode"),
    (0x0002, "Quality"),
    (0x0003, "FocusingMode"),
    (0x0004, "FlashMode"),
    (0x0005, "FlashIntensity"),
    (0x0006, "ObjectDistance"),
    (0x0007, "WhiteBalance"),
    (0x000A, "DigitalZoom"),
    (0x000B, "Sharpness"),
    (0x000C, "Contrast"),
    (0x000D, "Saturation"),
    (0x0014, "CCDSensitivity"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_FUJI: &[(u16, &str)] = &[
    (0x0000, "Version"),
    (0x1000, "Quality"),
    (0x1001, "Sharpness"),
    (0x1002, "WhiteBalance"),
    (0x1003, "Color"),
    (0x1004, "Tone"),
    (0x1010, "FlashMode"),
    (0x1011, "FlashStrength"),
    (0x1020, "Macro"),
    (0x1021, "FocusMode"),
    (0x1030, "SlowSync"),
    (0x1031, "PictureMode"),
    (0x1100, "ContTake"),
    (0x1300, "BlurWarning"),
    (0x1301, "FocusWarning"),
    (0x1302, "AEWarning "),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_NIKON: &[(u16, &str)] = &[
    (0x0003, "Quality"),
    (0x0004, "ColorMode"),
    (0x0005, "ImageAdjustment"),
    (0x0006, "CCDSensitivity"),
    (0x0007, "WhiteBalance"),
    (0x0008, "Focus"),
    (0x000A, "DigitalZoom"),
    (0x000B, "Converter"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_NIKON_990: &[(u16, &str)] = &[
    (0x0001, "Version"),
    (0x0002, "ISOSetting"),
    (0x0003, "ColorMode"),
    (0x0004, "Quality"),
    (0x0005, "WhiteBalance"),
    (0x0006, "ImageSharpening"),
    (0x0007, "FocusMode"),
    (0x0008, "FlashSetting"),
    (0x000F, "ISOSelection"),
    (0x0080, "ImageAdjustment"),
    (0x0082, "AuxiliaryLens"),
    (0x0085, "ManualFocusDistance"),
    (0x0086, "DigitalZoom"),
    (0x0088, "AFFocusPosition"),
    (0x0010, "DataDump"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_OLYMPUS: &[(u16, &str)] = &[
    (0x0200, "SpecialMode"),
    (0x0201, "JPEGQuality"),
    (0x0202, "Macro"),
    (0x0204, "DigitalZoom"),
    (0x0207, "SoftwareRelease"),
    (0x0208, "PictureInfo"),
    (0x0209, "CameraId"),
    (0x0F00, "DataDump"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_SAMSUNG: &[(u16, &str)] = &[
    (0x0001, "Version"),
    (0x0021, "PictureWizard"),
    (0x0030, "LocalLocationName"),
    (0x0031, "LocationName"),
    (0x0035, "Preview"),
    (0x0043, "CameraTemperature"),
    (0xA001, "FirmwareName"),
    (0xA003, "LensType"),
    (0xA004, "LensFirmware"),
    (0xA010, "SensorAreas"),
    (0xA011, "ColorSpace"),
    (0xA012, "SmartRange"),
    (0xA013, "ExposureBiasValue"),
    (0xA014, "ISO"),
    (0xA018, "ExposureTime"),
    (0xA019, "FNumber"),
    (0xA01A, "FocalLengthIn35mmFormat"),
    (0xA020, "EncryptionKey"),
    (0xA021, "WB_RGGBLevelsUncorrected"),
    (0xA022, "WB_RGGBLevelsAuto"),
    (0xA023, "WB_RGGBLevelsIlluminator1"),
    (0xA024, "WB_RGGBLevelsIlluminator2"),
    (0xA028, "WB_RGGBLevelsBlack"),
    (0xA030, "ColorMatrix"),
    (0xA031, "ColorMatrixSRGB"),
    (0xA032, "ColorMatrixAdobeRGB"),
    (0xA040, "ToneCurve1"),
    (0xA041, "ToneCurve2"),
    (0xA042, "ToneCurve3"),
    (0xA043, "ToneCurve4"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_PANASONIC: &[(u16, &str)] = &[
    (0x0001, "Quality"),
    (0x0002, "FirmwareVersion"),
    (0x0003, "WhiteBalance"),
    (0x0007, "FocusMode"),
    (0x000F, "AFMode"),
    (0x001A, "ImageStabilization"),
    (0x001C, "Macro"),
    (0x001F, "ShootingMode"),
    (0x0020, "Audio"),
    (0x0021, "DataDump"),
    (0x0023, "WhiteBalanceBias"),
    (0x0024, "FlashBias"),
    (0x0025, "InternalSerialNumber"),
    (0x0026, "ExifVersion"),
    (0x0028, "ColorEffect"),
    (0x0029, "TimeSincePowerOn"),
    (0x002A, "BurstMode"),
    (0x002B, "SequenceNumber"),
    (0x002C, "Contrast"),
    (0x002D, "NoiseReduction"),
    (0x002E, "SelfTimer"),
    (0x0030, "Rotation"),
    (0x0031, "AFAssistLamp"),
    (0x0032, "ColorMode"),
    (0x0033, "BabyAge1"),
    (0x0034, "OpticalZoomMode"),
    (0x0035, "ConversionLens"),
    (0x0036, "TravelDay"),
    (0x0039, "Contrast"),
    (0x003A, "WorldTimeLocation"),
    (0x003B, "TextStamp1"),
    (0x003C, "ProgramISO"),
    (0x003D, "AdvancedSceneType"),
    (0x003E, "TextStamp2"),
    (0x003F, "FacesDetected"),
    (0x0040, "Saturation"),
    (0x0041, "Sharpness"),
    (0x0042, "FilmMode"),
    (0x0044, "ColorTempKelvin"),
    (0x0045, "BracketSettings"),
    (0x0046, "WBAdjustAB"),
    (0x0047, "WBAdjustGM"),
    (0x0048, "FlashCurtain"),
    (0x0049, "LongShutterNoiseReduction"),
    (0x004B, "ImageWidth"),
    (0x004C, "ImageHeight"),
    (0x004D, "AFPointPosition"),
    (0x004E, "FaceDetInfo"),
    (0x0051, "LensType"),
    (0x0052, "LensSerialNumber"),
    (0x0053, "AccessoryType"),
    (0x0054, "AccessorySerialNumber"),
    (0x0059, "Transform1"),
    (0x005D, "IntelligentExposure"),
    (0x0060, "LensFirmwareVersion"),
    (0x0061, "FaceRecInfo"),
    (0x0062, "FlashWarning"),
    (0x0065, "Title"),
    (0x0066, "BabyName"),
    (0x0067, "Location"),
    (0x0069, "Country"),
    (0x006B, "State"),
    (0x006D, "City"),
    (0x006F, "Landmark"),
    (0x0070, "IntelligentResolution"),
    (0x0077, "BurstSheed"),
    (0x0079, "IntelligentDRange"),
    (0x007C, "ClearRetouch"),
    (0x0080, "City2"),
    (0x0086, "ManometerPressure"),
    (0x0089, "PhotoStyle"),
    (0x008A, "ShadingCompensation"),
    (0x008C, "AccelerometerZ"),
    (0x008D, "AccelerometerX"),
    (0x008E, "AccelerometerY"),
    (0x008F, "CameraOrientation"),
    (0x0090, "RollAngle"),
    (0x0091, "PitchAngle"),
    (0x0093, "SweepPanoramaDirection"),
    (0x0094, "PanoramaFieldOfView"),
    (0x0096, "TimerRecording"),
    (0x009D, "InternalNDFilter"),
    (0x009E, "HDR"),
    (0x009F, "ShutterType"),
    (0x00A3, "ClearRetouchValue"),
    (0x00AB, "TouchAE"),
    (0x0E00, "PrintIM"),
    (0x8000, "MakerNoteVersion"),
    (0x8001, "SceneMode"),
    (0x8004, "WBRedLevel"),
    (0x8005, "WBGreenLevel"),
    (0x8006, "WBBlueLevel"),
    (0x8007, "FlashFired"),
    (0x8008, "TextStamp3"),
    (0x8009, "TextStamp4"),
    (0x8010, "BabyAge2"),
    (0x8012, "Transform2"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_DJI: &[(u16, &str)] = &[
    (0x0001, "Make"),
    (0x0003, "SpeedX"),
    (0x0004, "SpeedY"),
    (0x0005, "SpeedZ"),
    (0x0006, "Pitch"),
    (0x0007, "Yaw"),
    (0x0008, "Roll"),
    (0x0009, "CameraPitch"),
    (0x000A, "CameraYaw"),
    (0x000B, "CameraRoll"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_SONY: &[(u16, &str)] = &[
    (0x0102, "Quality"),
    (0x0104, "FlashExposureComp"),
    (0x0105, "Teleconverter"),
    (0x0112, "WhiteBalanceFineTune"),
    (0x0114, "CameraSettings"),
    (0x0115, "WhiteBalance"),
    (0x0116, "ExtraInfo"),
    (0x0E00, "PrintIM"),
    (0x1000, "MultiBurstMode"),
    (0x1001, "MultiBurstImageWidth"),
    (0x1002, "MultiBurstImageHeight"),
    (0x1003, "Panorama"),
    (0x2001, "PreviewImage"),
    (0x2002, "Rating"),
    (0x2004, "Contrast"),
    (0x2005, "Saturation"),
    (0x2006, "Sharpness"),
    (0x2007, "Brightness"),
    (0x2008, "LongExposureNoiseReduction"),
    (0x2009, "HighISONoiseReduction"),
    (0x200A, "AutoHDR"),
    (0x3000, "ShotInfo"),
    (0xB000, "FileFormat"),
    (0xB001, "SonyModelID"),
    (0xB020, "ColorReproduction"),
    (0xB021, "ColorTemperature"),
    (0xB022, "ColorCompensationFilter"),
    (0xB023, "SceneMode"),
    (0xB024, "ZoneMatching"),
    (0xB025, "DynamicRangeOptimizer"),
    (0xB026, "ImageStabilization"),
    (0xB027, "LensID"),
    (0xB028, "MinoltaMakerNote"),
    (0xB029, "ColorMode"),
    (0xB02B, "FullImageSize"),
    (0xB02C, "PreviewImageSize"),
    (0xB040, "Macro"),
    (0xB041, "ExposureMode"),
    (0xB042, "FocusMode"),
    (0xB043, "AFMode"),
    (0xB044, "AFIlluminator"),
    (0xB047, "JPEGQuality"),
    (0xB048, "FlashLevel"),
    (0xB049, "ReleaseMode"),
    (0xB04A, "SequenceNumber"),
    (0xB04B, "AntiBlur"),
    (0xB04E, "FocusMode"),
    (0xB04F, "DynamicRangeOptimizer"),
    (0xB050, "HighISONoiseReduction2"),
    (0xB052, "IntelligentAuto"),
    (0xB054, "WhiteBalance2"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_PENTAX: &[(u16, &str)] = &[
    (0x0000, "Version"),
    (0x0001, "Mode"),
    (0x0002, "PreviewResolution"),
    (0x0003, "PreviewLength"),
    (0x0004, "PreviewOffset"),
    (0x0005, "ModelID"),
    (0x0006, "Date"),
    (0x0007, "Time"),
    (0x0008, "Quality"),
    (0x0009, "Size"),
    (0x000C, "Flash"),
    (0x000D, "Focus"),
    (0x000E, "AFPoint"),
    (0x000F, "AFPointInFocus"),
    (0x0012, "ExposureTime"),
    (0x0013, "FNumber"),
    (0x0014, "ISO"),
    (0x0016, "ExposureCompensation"),
    (0x0017, "MeteringMode"),
    (0x0018, "AutoBracketing"),
    (0x0019, "WhiteBalance"),
    (0x001A, "WhiteBalanceMode"),
    (0x001B, "BlueBalance"),
    (0x001C, "RedBalance"),
    (0x001D, "FocalLength"),
    (0x001E, "DigitalZoom"),
    (0x001F, "Saturation"),
    (0x0020, "Contrast"),
    (0x0021, "Sharpness"),
    (0x0022, "Location"),
    (0x0023, "Hometown"),
    (0x0024, "Destination"),
    (0x0025, "HometownDST"),
    (0x0026, "DestinationDST"),
    (0x0027, "DSPFirmwareVersion"),
    (0x0028, "CPUFirmwareVersion"),
    (0x0029, "FrameNumber"),
    (0x002D, "EffectiveLV"),
    (0x0032, "ImageProcessing"),
    (0x0033, "PictureMode"),
    (0x0034, "DriveMode"),
    (0x0037, "ColorSpace"),
    (0x0038, "ImageAreaOffset"),
    (0x0039, "RawImageSize"),
    (0x003E, "PreviewImageBorders"),
    (0x003F, "LensType"),
    (0x0040, "SensitivityAdjust"),
    (0x0041, "DigitalFilter"),
    (0x0047, "Temperature"),
    (0x0048, "AELock"),
    (0x0049, "NoiseReduction"),
    (0x004D, "FlashExposureCompensation"),
    (0x004F, "ImageTone"),
    (0x0050, "ColorTemperature"),
    (0x005C, "ShakeReduction"),
    (0x005D, "ShutterCount"),
    (0x0069, "DynamicRangeExpansion"),
    (0x0071, "HighISONoiseReduction"),
    (0x0072, "AFAdjustment"),
    (0x0200, "BlackPoint"),
    (0x0201, "WhitePoint"),
    (0x0205, "ShotInfo"),
    (0x0206, "AEInfo"),
    (0x0207, "LensInfo"),
    (0x0208, "FlashInfo"),
    (0x0209, "AEMeteringSegments"),
    (0x020A, "FlashADump"),
    (0x020B, "FlashBDump"),
    (0x020D, "WB_RGGBLevelsDaylight"),
    (0x020E, "WB_RGGBLevelsShade"),
    (0x020F, "WB_RGGBLevelsCloudy"),
    (0x0210, "WB_RGGBLevelsTungsten"),
    (0x0211, "WB_RGGBLevelsFluorescentD"),
    (0x0212, "WB_RGGBLevelsFluorescentN"),
    (0x0213, "WB_RGGBLevelsFluorescentW"),
    (0x0214, "WB_RGGBLevelsFlash"),
    (0x0215, "CameraInfo"),
    (0x0216, "BatteryInfo"),
    (0x021F, "AFInfo"),
    (0x0222, "ColorInfo"),
    (0x0229, "SerialNumber"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_MINOLTA: &[(u16, &str)] = &[
    (0x0000, "Version"),
    (0x0001, "CameraSettingsStdOld"),
    (0x0003, "CameraSettingsStdNew"),
    (0x0004, "CameraSettings7D"),
    (0x0018, "ImageStabilizationData"),
    (0x0020, "WBInfoA100"),
    (0x0040, "CompressedImageSize"),
    (0x0081, "Thumbnail"),
    (0x0088, "ThumbnailOffset"),
    (0x0089, "ThumbnailLength"),
    (0x0100, "SceneMode"),
    (0x0101, "ColorMode"),
    (0x0102, "Quality"),
    (0x0104, "FlashExposureComp"),
    (0x0105, "Teleconverter"),
    (0x0107, "ImageStabilization"),
    (0x0109, "RawAndJpgRecording"),
    (0x010A, "ZoneMatching"),
    (0x010B, "ColorTemperature"),
    (0x010C, "LensID"),
    (0x0111, "ColorCompensationFilter"),
    (0x0112, "WhiteBalanceFineTune"),
    (0x0113, "ImageStabilizationA100"),
    (0x0114, "CameraSettings5D"),
    (0x0115, "WhiteBalance"),
    (0x0E00, "PrintIM"),
    (0x0F00, "CameraSettingsZ1"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_SIGMA: &[(u16, &str)] = &[
    (0x0002, "SerialNumber"),
    (0x0003, "DriveMode"),
    (0x0004, "ResolutionMode"),
    (0x0005, "AutofocusMode"),
    (0x0006, "FocusSetting"),
    (0x0007, "WhiteBalance"),
    (0x0008, "ExposureMode"),
    (0x0009, "MeteringMode"),
    (0x000A, "LensRange"),
    (0x000B, "ColorSpace"),
    (0x000C, "Exposure"),
    (0x000D, "Contrast"),
    (0x000E, "Shadow"),
    (0x000F, "Highlight"),
    (0x0010, "Saturation"),
    (0x0011, "Sharpness"),
    (0x0012, "FillLight"),
    (0x0014, "ColorAdjustment"),
    (0x0015, "AdjustmentMode"),
    (0x0016, "Quality"),
    (0x0017, "Firmware"),
    (0x0018, "Software"),
    (0x0019, "AutoBracket"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_KYOCERA: &[(u16, &str)] = &[
    (0x0001, "FormatThumbnail"),
    (0x0E00, "PrintImageMatchingInfo"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

pub const TAG_TABLE_VND_RICOH: &[(u16, &str)] = &[
    (0x0001, "MakerNoteDataType"),
    (0x0002, "Version"),
    (0x0E00, "PrintImageMatchingInfo"),
    (0x2001, "RicohCameraInfoMakerNoteSubIFD"),
    (0xFFFF, "No tag value"),
    (0xFFFE, "Computed value"),
];

// =====================================================================================
// Format, tag and marker constants
// =====================================================================================

const NUM_FORMATS: u32 = 13;
const PHP_TIFF_BYTES_PER_FORMAT: [usize; 14] = [0, 1, 1, 2, 4, 8, 1, 1, 2, 4, 8, 4, 8, 1];

const TAG_FMT_BYTE: u32 = 1;
const TAG_FMT_STRING: u32 = 2;
const TAG_FMT_USHORT: u32 = 3;
const TAG_FMT_ULONG: u32 = 4;
const TAG_FMT_URATIONAL: u32 = 5;
const TAG_FMT_SBYTE: u32 = 6;
const TAG_FMT_UNDEFINED: u32 = 7;
const TAG_FMT_SSHORT: u32 = 8;
const TAG_FMT_SLONG: u32 = 9;
const TAG_FMT_SRATIONAL: u32 = 10;
const TAG_FMT_SINGLE: u32 = 11;
const TAG_FMT_DOUBLE: u32 = 12;
const TAG_FMT_IFD: u32 = 13;

const TAG_COPYRIGHT: u32 = 0x8298;
const TAG_EXPOSURETIME: u32 = 0x829A;
const TAG_FNUMBER: u32 = 0x829D;
const TAG_EXIF_IFD_POINTER: u32 = 0x8769;
const TAG_GPS_IFD_POINTER: u32 = 0x8825;
const TAG_SHUTTERSPEED: u32 = 0x9201;
const TAG_APERTURE: u32 = 0x9202;
const TAG_MAX_APERTURE: u32 = 0x9205;
const TAG_SUBJECT_DISTANCE: u32 = 0x9206;
const TAG_MAKER_NOTE: u32 = 0x927C;
const TAG_USERCOMMENT: u32 = 0x9286;
const TAG_XP_TITLE: u32 = 0x9C9B;
const TAG_XP_COMMENTS: u32 = 0x9C9C;
const TAG_XP_AUTHOR: u32 = 0x9C9D;
const TAG_XP_KEYWORDS: u32 = 0x9C9E;
const TAG_XP_SUBJECT: u32 = 0x9C9F;
const TAG_COMP_IMAGE_WIDTH: u32 = 0xA002;
const TAG_COMP_IMAGE_HEIGHT: u32 = 0xA003;
const TAG_INTEROP_IFD_POINTER: u32 = 0xA005;
const TAG_FOCALPLANE_X_RES: u32 = 0xA20E;
const TAG_FOCALPLANE_RESOLUTION_UNIT: u32 = 0xA210;
const TAG_SUB_IFD: u32 = 0x014A;
const TAG_IMAGEWIDTH: u32 = 0x0100;
const TAG_IMAGEHEIGHT: u32 = 0x0101;
const TAG_PHOTOMETRIC_INTERPRETATION: u32 = 0x0106;
const TAG_STRIP_OFFSETS: u32 = 0x0111;
const TAG_STRIP_BYTE_COUNTS: u32 = 0x0117;
const TAG_JPEG_INTERCHANGE_FORMAT: u32 = 0x0201;
const TAG_JPEG_INTERCHANGE_FORMAT_LEN: u32 = 0x0202;
const TAG_MAKE: u32 = 0x010F;
const TAG_MODEL: u32 = 0x0110;

const PMI_BLACK_IS_ZERO: u64 = 0;
const PMI_WHITE_IS_ZERO: u64 = 1;
const PMI_RGB: u64 = 2;
const PMI_PALETTE_COLOR: u64 = 3;
const PMI_TRANSPARENCY_MASK: u64 = 4;
const PMI_SEPARATED: u64 = 5;
const PMI_YCBCR: u64 = 6;
const PMI_CIELAB: u64 = 8;

const MARKER_COM: u32 = 0xFE;
const MARKER_SOS: u32 = 0xDA;
const MARKER_EOI: u32 = 0xD9;
const MARKER_EXIF: u32 = 0xE1;
const MARKER_APP12: u32 = 0xEC;
const MARKER_PSEUDO: u32 = 0x123;

const IMAGE_FILETYPE_UNKNOWN: i32 = 0;
const IMAGE_FILETYPE_JPEG: i32 = 2;
const IMAGE_FILETYPE_TIFF_II: i32 = 7;
const IMAGE_FILETYPE_TIFF_MM: i32 = 8;
const IMAGE_FILETYPE_HEIF: i32 = 20;
const IMAGE_FILETYPE_SVG: i32 = 21;
const MAX_SVG_PROBE_BYTES: usize = 10 * 1024 * 1024;

const MAX_IFD_NESTING_LEVEL: i32 = 10;
const MAX_IFD_TAGS: i32 = 1000;

const ERROR_FILEEOF: &str = "Unexpected end of file reached";
const ERROR_CORRUPT: &str = "File structure corrupted";
const ERROR_THUMBEOF: &str = "Thumbnail goes IFD boundary or end of file reached";

// Section indices and FOUND_* bits.
const SECTION_FILE: usize = 0;
const SECTION_COMPUTED: usize = 1;
const SECTION_ANY_TAG: usize = 2;
const SECTION_IFD0: usize = 3;
const SECTION_THUMBNAIL: usize = 4;
const SECTION_COMMENT: usize = 5;
const SECTION_APP0: usize = 6;
const SECTION_EXIF: usize = 7;
const SECTION_FPIX: usize = 8;
const SECTION_GPS: usize = 9;
const SECTION_INTEROP: usize = 10;
const SECTION_APP12: usize = 11;
const SECTION_WINXP: usize = 12;
const SECTION_MAKERNOTE: usize = 13;
const SECTION_COUNT: usize = 14;

const FOUND_FILE: i32 = 1 << SECTION_FILE;
const FOUND_COMPUTED: i32 = 1 << SECTION_COMPUTED;
const FOUND_ANY_TAG: i32 = 1 << SECTION_ANY_TAG;
const FOUND_IFD0: i32 = 1 << SECTION_IFD0;
const FOUND_THUMBNAIL: i32 = 1 << SECTION_THUMBNAIL;
const FOUND_EXIF: i32 = 1 << SECTION_EXIF;
const FOUND_GPS: i32 = 1 << SECTION_GPS;
const FOUND_INTEROP: i32 = 1 << SECTION_INTEROP;
const FOUND_WINXP: i32 = 1 << SECTION_WINXP;
const FOUND_MAKERNOTE: i32 = 1 << SECTION_MAKERNOTE;

fn section_name(section: usize) -> &'static str {
    match section {
        SECTION_FILE => "FILE",
        SECTION_COMPUTED => "COMPUTED",
        SECTION_ANY_TAG => "ANY_TAG",
        SECTION_IFD0 => "IFD0",
        SECTION_THUMBNAIL => "THUMBNAIL",
        SECTION_COMMENT => "COMMENT",
        SECTION_APP0 => "APP0",
        SECTION_EXIF => "EXIF",
        SECTION_FPIX => "FPIX",
        SECTION_GPS => "GPS",
        SECTION_INTEROP => "INTEROP",
        SECTION_APP12 => "APP12",
        SECTION_WINXP => "WINXP",
        SECTION_MAKERNOTE => "MAKERNOTE",
        _ => "",
    }
}

fn tag_table_for(section: usize) -> &'static [(u16, &'static str)] {
    match section {
        SECTION_GPS => TAG_TABLE_GPS,
        SECTION_INTEROP => TAG_TABLE_IOP,
        _ => TAG_TABLE_IFD,
    }
}

/// `exif_get_sectionlist`: "A, B, C" with the trailing ", " removed.
fn section_list(sections: i32) -> String {
    let mut s = String::new();
    for i in 0..SECTION_COUNT {
        if sections & (1 << i) != 0 {
            s.push_str(section_name(i));
            s.push_str(", ");
        }
    }
    if s.len() > 2 {
        s.truncate(s.len() - 2);
    }
    s
}

fn tagname(tag: u32, table: &[(u16, &'static str)]) -> Option<&'static str> {
    table
        .iter()
        .find(|(t, _)| *t as u32 == tag)
        .map(|(_, d)| *d)
}

fn tagname_debug(tag: u32, table: &[(u16, &'static str)]) -> &'static str {
    tagname(tag, table).unwrap_or("UndefinedTag")
}

fn tagname_key(tag: u32, table: &[(u16, &'static str)]) -> String {
    match tagname(tag, table) {
        Some(d) => d.to_string(),
        None => format!("UndefinedTag:0x{tag:04X}"),
    }
}

// =====================================================================================
// Byte-order accessors (php_ifd_get* / php_ifd_set*)
// =====================================================================================

fn get16u(b: &[u8], motorola: i32) -> u32 {
    if motorola != 0 {
        ((b[0] as u32) << 8) | b[1] as u32
    } else {
        ((b[1] as u32) << 8) | b[0] as u32
    }
}

fn get16s(b: &[u8], motorola: i32) -> i32 {
    get16u(b, motorola) as u16 as i16 as i32
}

fn get32u(b: &[u8], motorola: i32) -> u32 {
    if motorola != 0 {
        ((b[0] as u32) << 24) | ((b[1] as u32) << 16) | ((b[2] as u32) << 8) | b[3] as u32
    } else {
        ((b[3] as u32) << 24) | ((b[2] as u32) << 16) | ((b[1] as u32) << 8) | b[0] as u32
    }
}

/// `php_ifd_get32s` is declared `unsigned`, so its callers that expect a
/// double or a size_t see the unsigned bit pattern.
fn get32s_unsigned(b: &[u8], motorola: i32) -> u32 {
    get32u(b, motorola)
}

fn get32s(b: &[u8], motorola: i32) -> i32 {
    get32u(b, motorola) as i32
}

fn get64u(b: &[u8], motorola: i32) -> u64 {
    let mut v: u64 = 0;
    for i in 0..8 {
        let byte = if motorola != 0 { b[i] } else { b[7 - i] };
        v = (v << 8) | byte as u64;
    }
    v
}

/// `php_ifd_get_float`: always reads the value in Intel order.
fn get_float(b: &[u8]) -> f32 {
    f32::from_bits(get32u(b, 0))
}

fn get_double(b: &[u8]) -> f64 {
    f64::from_bits(get64u(b, 0))
}

fn set16u(out: &mut [u8], value: u32, motorola: i32) {
    if motorola != 0 {
        out[0] = (value >> 8) as u8;
        out[1] = value as u8;
    } else {
        out[1] = (value >> 8) as u8;
        out[0] = value as u8;
    }
}

fn set32u(out: &mut [u8], value: u64, motorola: i32) {
    if motorola != 0 {
        out[0] = (value >> 24) as u8;
        out[1] = (value >> 16) as u8;
        out[2] = (value >> 8) as u8;
        out[3] = value as u8;
    } else {
        out[3] = (value >> 24) as u8;
        out[2] = (value >> 16) as u8;
        out[1] = (value >> 8) as u8;
        out[0] = value as u8;
    }
}

fn jpg_get16(b: &[u8]) -> u32 {
    ((b[0] as u32) << 8) | b[1] as u32
}

// =====================================================================================
// Value conversions
// =====================================================================================

fn convert_any_format(v: &[u8], format: u32, motorola: i32) -> f64 {
    match format {
        TAG_FMT_SBYTE => v[0] as i8 as f64,
        TAG_FMT_BYTE => v[0] as f64,
        TAG_FMT_USHORT => get16u(v, motorola) as f64,
        TAG_FMT_ULONG => get32u(v, motorola) as f64,
        TAG_FMT_URATIONAL => {
            let den = get32u(&v[4..], motorola);
            if den == 0 {
                0.0
            } else {
                get32u(v, motorola) as f64 / den as f64
            }
        }
        TAG_FMT_SRATIONAL => {
            let den = get32s(&v[4..], motorola);
            if den == 0 {
                0.0
            } else {
                get32s(v, motorola) as f64 / den as f64
            }
        }
        TAG_FMT_SSHORT => get16s(v, motorola) as f64,
        TAG_FMT_SLONG => get32s_unsigned(v, motorola) as f64,
        TAG_FMT_SINGLE => get_float(v) as f64,
        TAG_FMT_DOUBLE => get_double(v),
        _ => 0.0,
    }
}

fn rewrite_tag_format_to_unsigned(format: u32) -> u32 {
    match format {
        TAG_FMT_SBYTE => TAG_FMT_BYTE,
        TAG_FMT_SRATIONAL => TAG_FMT_URATIONAL,
        TAG_FMT_SSHORT => TAG_FMT_USHORT,
        TAG_FMT_SLONG => TAG_FMT_ULONG,
        other => other,
    }
}

fn float_to_u64(x: f32) -> u64 {
    if x < 0.0 || x.is_nan() {
        0
    } else if x as f64 > u64::MAX as f64 {
        u64::MAX
    } else {
        x as u64
    }
}

fn double_to_u64(x: f64) -> u64 {
    if x < 0.0 || x.is_nan() {
        0
    } else if x > u64::MAX as f64 {
        u64::MAX
    } else {
        x as u64
    }
}

fn convert_any_to_int(v: &[u8], format: u32, motorola: i32) -> u64 {
    match format {
        TAG_FMT_SBYTE => v[0] as i8 as i64 as u64,
        TAG_FMT_BYTE => v[0] as u64,
        TAG_FMT_USHORT => get16u(v, motorola) as u64,
        TAG_FMT_ULONG => get32u(v, motorola) as u64,
        TAG_FMT_URATIONAL => {
            let den = get32u(&v[4..], motorola);
            u64::from(get32u(v, motorola).checked_div(den).unwrap_or(0))
        }
        TAG_FMT_SRATIONAL => {
            let num = get32s(v, motorola);
            let den = get32s(&v[4..], motorola);
            if den == 0 {
                0
            } else if num == i32::MIN && den == -1 {
                i32::MAX as u64
            } else {
                (num / den) as i64 as u64
            }
        }
        TAG_FMT_SSHORT => get16u(v, motorola) as u64,
        TAG_FMT_SLONG => get32s_unsigned(v, motorola) as u64,
        TAG_FMT_SINGLE => float_to_u64(get_float(v)),
        TAG_FMT_DOUBLE => double_to_u64(get_double(v)),
        _ => 0,
    }
}

/// A C string's bytes: everything up to the first NUL.
fn cstr(b: &[u8]) -> &[u8] {
    match b.iter().position(|&c| c == 0) {
        Some(p) => &b[..p],
        None => b,
    }
}

// =====================================================================================
// Image info storage
// =====================================================================================

#[derive(Clone)]
enum IVal {
    /// BYTE / SBYTE / UNDEFINED / STRING: `length` bytes
    S(Vec<u8>),
    /// USHORT / ULONG
    U(Vec<u32>),
    /// SSHORT / SLONG
    I(Vec<i32>),
    UR(Vec<(u32, u32)>),
    SR(Vec<(i32, i32)>),
    F(Vec<f32>),
    D(Vec<f64>),
}

struct IData {
    tag: u16,
    format: u32,
    /// string length, or the numeric component count
    length: usize,
    name: Vec<u8>,
    val: IVal,
}

impl IData {
    fn byte_size(&self) -> usize {
        let val_bytes = match &self.val {
            IVal::S(v) => v.len(),
            IVal::U(v) => v.len().saturating_mul(4),
            IVal::I(v) => v.len().saturating_mul(4),
            IVal::UR(v) => v.len().saturating_mul(8),
            IVal::SR(v) => v.len().saturating_mul(8),
            IVal::F(v) => v.len().saturating_mul(4),
            IVal::D(v) => v.len().saturating_mul(8),
        };
        64usize
            .saturating_add(self.name.len())
            .saturating_add(val_bytes)
    }
}

#[derive(Default)]
struct Thumbnail {
    filetype: i32,
    width: u64,
    height: u64,
    size: u64,
    offset: u64,
    data: Option<Vec<u8>>,
}

#[allow(
    clippy::large_enum_variant,
    reason = "Keep owned streams inline to avoid a second allocation per EXIF reader"
)]
enum Src<'a> {
    Owned(Stream),
    Borrowed(StreamBorrow<'a>),
}

impl std::ops::Deref for Src<'_> {
    type Target = Stream;
    fn deref(&self) -> &Stream {
        match self {
            Src::Owned(s) => s,
            Src::Borrowed(s) => s,
        }
    }
}

impl std::ops::DerefMut for Src<'_> {
    fn deref_mut(&mut self) -> &mut Stream {
        match self {
            Src::Owned(s) => s,
            Src::Borrowed(s) => s,
        }
    }
}

struct ImageInfo<'a> {
    infile: Option<Src<'a>>,
    file_name: Option<Vec<u8>>,
    file_date_time: i64,
    file_size: u64,
    file_type: i32,
    height: i32,
    width: i32,
    is_color: i32,

    make: Option<Vec<u8>>,
    model: Option<Vec<u8>>,

    aperture_f_number: f32,
    exposure_time: f32,
    focalplane_units: f64,
    ccd_width: f32,
    focalplane_x_res: f64,
    exif_image_width: u64,
    focal_length: f32,
    distance: f32,

    motorola_intel: i32,

    user_comment: Option<Vec<u8>>,
    user_comment_length: usize,
    user_comment_encoding: Option<Vec<u8>>,
    encode_unicode: Vec<u8>,
    decode_unicode_be: Vec<u8>,
    decode_unicode_le: Vec<u8>,
    encode_jis: Vec<u8>,
    decode_jis_be: Vec<u8>,
    decode_jis_le: Vec<u8>,
    copyright: Option<Vec<u8>>,
    copyright_photographer: Option<Vec<u8>>,
    copyright_editor: Option<Vec<u8>>,

    xp_fields: Vec<(u16, Vec<u8>)>,

    thumbnail: Thumbnail,

    sections_found: i32,
    info_list: Vec<Vec<IData>>,
    /// the JPEG sections read so far (marker, bytes)
    file_sections: Vec<(u32, Vec<u8>)>,
    retained_bytes: usize,

    read_thumbnail: bool,
    read_all: bool,
    ifd_nesting_level: i32,
    ifd_count: i32,
    num_errors: i32,
}

impl<'a> ImageInfo<'a> {
    fn new() -> Self {
        ImageInfo {
            infile: None,
            file_name: None,
            file_date_time: 0,
            file_size: 0,
            file_type: IMAGE_FILETYPE_UNKNOWN,
            height: 0,
            width: 0,
            is_color: 0,
            make: None,
            model: None,
            aperture_f_number: 0.0,
            exposure_time: 0.0,
            focalplane_units: 0.0,
            ccd_width: 0.0,
            focalplane_x_res: 0.0,
            exif_image_width: 0,
            focal_length: 0.0,
            distance: 0.0,
            motorola_intel: -1,
            user_comment: None,
            user_comment_length: 0,
            user_comment_encoding: None,
            encode_unicode: Vec::new(),
            decode_unicode_be: Vec::new(),
            decode_unicode_le: Vec::new(),
            encode_jis: Vec::new(),
            decode_jis_be: Vec::new(),
            decode_jis_le: Vec::new(),
            copyright: None,
            copyright_photographer: None,
            copyright_editor: None,
            xp_fields: Vec::new(),
            thumbnail: Thumbnail {
                filetype: IMAGE_FILETYPE_UNKNOWN,
                ..Default::default()
            },
            sections_found: 0,
            info_list: (0..SECTION_COUNT).map(|_| Vec::new()).collect(),
            file_sections: Vec::new(),
            retained_bytes: 0,
            read_thumbnail: false,
            read_all: false,
            ifd_nesting_level: 0,
            ifd_count: 0,
            num_errors: 0,
        }
    }

    // ---------------------------------------------------------------------------------
    // exif_iif_add_*
    // ---------------------------------------------------------------------------------

    fn push_data(&mut self, section: usize, d: IData) {
        self.retained_bytes = self.retained_bytes.saturating_add(d.byte_size());
        if self.retained_bytes > 65536 && crate::mem::demand_raw(self.retained_bytes) {
            return;
        }
        self.info_list[section].push(d);
        self.sections_found |= 1 << section;
    }

    /// `exif_iif_add_value`.
    #[allow(
        clippy::too_many_arguments,
        reason = "Keep the EXIF tag fields and decoding context explicit"
    )]
    fn add_value(
        &mut self,
        vm: &mut Vm,
        section: usize,
        name: &str,
        tag: u32,
        format: u32,
        length: usize,
        value: Option<&[u8]>,
        value_len: usize,
    ) {
        let mut tag = tag as u16;
        let mut length = length;
        let mut value = value;

        let val = match format {
            TAG_FMT_STRING => {
                if length > value_len {
                    self.err(
                        vm,
                        E::WARNING,
                        &format!("length > value_len: {length} > {value_len}"),
                    );
                    value = None;
                }
                match value {
                    Some(v) => {
                        // zend_strnlen(value, length)
                        let lim = length.min(v.len());
                        let n = match v[..lim].iter().position(|&c| c == 0) {
                            Some(p) => p,
                            None => lim,
                        };
                        length = n;
                        IVal::S(v[..n].to_vec())
                    }
                    None => {
                        length = 0;
                        IVal::S(Vec::new())
                    }
                }
            }
            TAG_FMT_SBYTE | TAG_FMT_BYTE | TAG_FMT_UNDEFINED => {
                if length == 0 {
                    IVal::S(Vec::new())
                } else {
                    let (n, v) = self.add_undefined(vm, tag, length, value, value_len);
                    length = n;
                    v
                }
            }
            _ => {
                // The C code overwrites the *tag* here (not the format).
                tag = TAG_FMT_UNDEFINED as u16;
                if length == 0 {
                    IVal::S(Vec::new())
                } else {
                    match format {
                        TAG_FMT_USHORT | TAG_FMT_ULONG | TAG_FMT_URATIONAL | TAG_FMT_SSHORT
                        | TAG_FMT_SLONG | TAG_FMT_SRATIONAL | TAG_FMT_SINGLE | TAG_FMT_DOUBLE => {
                            self.add_numeric(vm, format, length, value, value_len)
                        }
                        _ => {
                            let (n, v) = self.add_undefined(vm, tag, length, value, value_len);
                            length = n;
                            v
                        }
                    }
                }
            }
        };
        self.push_data(
            section,
            IData {
                tag,
                format,
                length,
                name: name.as_bytes().to_vec(),
                val,
            },
        );
    }

    /// Returns the possibly-reduced length; a missing value sets it to 0, which
    /// the output array renders as NULL.
    fn add_undefined(
        &mut self,
        vm: &mut Vm,
        tag: u16,
        length: usize,
        value: Option<&[u8]>,
        value_len: usize,
    ) -> (usize, IVal) {
        let mut length = length;
        let value = if length > value_len {
            self.err(
                vm,
                E::WARNING,
                &format!("length > value_len: {length} > {value_len}"),
            );
            None
        } else {
            value
        };
        match value {
            Some(v) => {
                let v = &v[..length.min(v.len())];
                if tag as u32 == TAG_MAKER_NOTE {
                    length = v.iter().position(|&c| c == 0).unwrap_or(length);
                }
                (length, IVal::S(v[..length.min(v.len())].to_vec()))
            }
            None => (0, IVal::S(Vec::new())),
        }
    }

    fn add_numeric(
        &mut self,
        vm: &mut Vm,
        format: u32,
        length: usize,
        value: Option<&[u8]>,
        value_len: usize,
    ) -> IVal {
        let bytes = PHP_TIFF_BYTES_PER_FORMAT[format as usize];
        let v = value.unwrap_or(&[]);
        let motorola = self.motorola_intel;
        let mut u = Vec::new();
        let mut i = Vec::new();
        let mut ur = Vec::new();
        let mut sr = Vec::new();
        let mut f = Vec::new();
        let mut d = Vec::new();
        for idx in 0..length {
            if value_len.saturating_sub(idx * bytes) < bytes || (idx + 1) * bytes > v.len() {
                self.err(vm, E::WARNING, "Value too short");
                break;
            }
            let p = &v[idx * bytes..];
            match format {
                TAG_FMT_USHORT => u.push(get16u(p, motorola)),
                TAG_FMT_ULONG => u.push(get32u(p, motorola)),
                TAG_FMT_URATIONAL => ur.push((get32u(p, motorola), get32u(&p[4..], motorola))),
                TAG_FMT_SSHORT => i.push(get16s(p, motorola)),
                TAG_FMT_SLONG => i.push(get32s(p, motorola)),
                TAG_FMT_SRATIONAL => {
                    sr.push((get32u(p, motorola) as i32, get32u(&p[4..], motorola) as i32))
                }
                TAG_FMT_SINGLE => f.push(get_float(p)),
                TAG_FMT_DOUBLE => d.push(get_double(p)),
                _ => {}
            }
        }
        // The C code keeps the requested component count even when the loop
        // stopped early; anything past the break is uninitialised there, so
        // pad with zeroes to stay deterministic.
        match format {
            TAG_FMT_USHORT | TAG_FMT_ULONG => {
                u.resize(length.max(u.len()), 0);
                IVal::U(u)
            }
            TAG_FMT_SSHORT | TAG_FMT_SLONG => {
                i.resize(length.max(i.len()), 0);
                IVal::I(i)
            }
            TAG_FMT_URATIONAL => {
                ur.resize(length.max(ur.len()), (0, 0));
                IVal::UR(ur)
            }
            TAG_FMT_SRATIONAL => {
                sr.resize(length.max(sr.len()), (0, 0));
                IVal::SR(sr)
            }
            TAG_FMT_SINGLE => {
                f.resize(length.max(f.len()), 0.0);
                IVal::F(f)
            }
            _ => {
                d.resize(length.max(d.len()), 0.0);
                IVal::D(d)
            }
        }
    }

    /// `exif_iif_add_tag`.
    #[allow(
        clippy::too_many_arguments,
        reason = "Keep the EXIF tag fields and decoding context explicit"
    )]
    fn add_tag(
        &mut self,
        vm: &mut Vm,
        section: usize,
        name: &str,
        tag: u32,
        format: u32,
        length: usize,
        value: Option<&[u8]>,
        value_len: usize,
    ) {
        self.add_value(vm, section, name, tag, format, length, value, value_len);
    }

    /// `exif_iif_add_int`.
    fn add_int(&mut self, section: usize, name: &str, value: i64) {
        self.push_data(
            section,
            IData {
                tag: 0xFFFF, // TAG_NONE
                format: TAG_FMT_SLONG,
                length: 1,
                name: name.as_bytes().to_vec(),
                val: IVal::I(vec![value as i32]),
            },
        );
    }

    /// `exif_iif_add_str`: `value` is a C string.
    fn add_str(&mut self, section: usize, name: &str, value: Option<&[u8]>) {
        if let Some(v) = value {
            self.push_data(
                section,
                IData {
                    tag: 0xFFFF,
                    format: TAG_FMT_STRING,
                    length: 1,
                    name: name.as_bytes().to_vec(),
                    val: IVal::S(cstr(v).to_vec()),
                },
            );
        }
    }

    /// `exif_iif_add_fmt`.
    fn add_fmt(&mut self, vm: &mut Vm, section: usize, name: &str, fmt: &str, args: &CallArgs) {
        if let Some(out) = php_sprintf(vm, fmt.as_bytes(), args, 0) {
            self.push_data(
                section,
                IData {
                    tag: 0xFFFF,
                    format: TAG_FMT_STRING,
                    length: 1,
                    name: name.as_bytes().to_vec(),
                    val: IVal::S(cstr(&out).to_vec()),
                },
            );
        }
    }

    /// `exif_iif_add_buffer`.
    fn add_buffer(&mut self, section: usize, name: &str, length: usize, value: &[u8]) {
        let mut s = value[..length.min(value.len())].to_vec();
        s.push(0);
        self.push_data(
            section,
            IData {
                tag: 0xFFFF,
                format: TAG_FMT_UNDEFINED,
                length,
                name: name.as_bytes().to_vec(),
                val: IVal::S(value[..length.min(value.len())].to_vec()),
            },
        );
    }

    // ---------------------------------------------------------------------------------
    // Output
    // ---------------------------------------------------------------------------------

    /// `add_assoc_image_info`.
    fn add_assoc(&self, out: &mut ZArray, sub_array: bool, section: usize) {
        if self.info_list[section].is_empty() {
            return;
        }
        // The C code hands `tmpi` the caller's zval when there is no sub array;
        // collect into a local and merge, which keeps the same key order.
        let mut target = ZArray::new();
        let mut idx = 0i64;
        let mut unknown = 0i64;
        for d in &self.info_list[section] {
            if crate::mem::overflow_pending() {
                return;
            }
            let name: Vec<u8> = if d.name.is_empty() {
                let n = format!("{unknown}");
                unknown += 1;
                n.into_bytes()
            } else {
                d.name.clone()
            };
            let key = Key::from_bytes(&name);
            if d.length == 0 {
                target.set(key, Zval::Null);
                continue;
            }
            match d.format {
                TAG_FMT_BYTE | TAG_FMT_SBYTE | TAG_FMT_UNDEFINED => {
                    let s = match &d.val {
                        IVal::S(s) => s.clone(),
                        _ => Vec::new(),
                    };
                    target.set(key, Zval::Str(ZStr::new(s)));
                }
                TAG_FMT_STRING => {
                    let s = match &d.val {
                        IVal::S(s) => cstr(s).to_vec(),
                        _ => Vec::new(),
                    };
                    if section == SECTION_COMMENT {
                        target.set(Key::Int(idx), Zval::Str(ZStr::new(s)));
                        idx += 1;
                    } else {
                        target.set(key, Zval::Str(ZStr::new(s)));
                    }
                }
                _ => {
                    let l = d.length;
                    let mut arr = ZArray::new();
                    for ap in 0..l {
                        if crate::mem::overflow_pending() {
                            return;
                        }
                        match (d.format, &d.val) {
                            (TAG_FMT_USHORT | TAG_FMT_ULONG, IVal::U(u)) => {
                                let v = u[ap] as i32 as i64;
                                if l == 1 {
                                    target.set(key.clone(), Zval::Long(v));
                                } else {
                                    arr.set(Key::Int(ap as i64), Zval::Long(v));
                                }
                            }
                            (TAG_FMT_SSHORT | TAG_FMT_SLONG, IVal::I(i)) => {
                                let v = i[ap] as i64;
                                if l == 1 {
                                    target.set(key.clone(), Zval::Long(v));
                                } else {
                                    arr.set(Key::Int(ap as i64), Zval::Long(v));
                                }
                            }
                            (TAG_FMT_URATIONAL, IVal::UR(ur)) => {
                                let s = format!("{}/{}", ur[ap].0, ur[ap].1);
                                if l == 1 {
                                    target.set(key.clone(), Zval::from(s));
                                } else {
                                    arr.set(Key::Int(ap as i64), Zval::from(s));
                                }
                            }
                            (TAG_FMT_SRATIONAL, IVal::SR(sr)) => {
                                let s = format!("{}/{}", sr[ap].0, sr[ap].1);
                                if l == 1 {
                                    target.set(key.clone(), Zval::from(s));
                                } else {
                                    arr.set(Key::Int(ap as i64), Zval::from(s));
                                }
                            }
                            (TAG_FMT_SINGLE, IVal::F(f)) => {
                                let v = f[ap] as f64;
                                if l == 1 {
                                    target.set(key.clone(), Zval::Double(v));
                                } else {
                                    arr.set(Key::Int(ap as i64), Zval::Double(v));
                                }
                            }
                            (TAG_FMT_DOUBLE, IVal::D(dd)) => {
                                let v = dd[ap];
                                if l == 1 {
                                    target.set(key.clone(), Zval::Double(v));
                                } else {
                                    arr.set(Key::Int(ap as i64), Zval::Double(v));
                                }
                            }
                            _ => {}
                        }
                    }
                    if l > 1 {
                        target.set(key, Zval::arr(arr));
                    }
                }
            }
        }
        if sub_array {
            out.set(
                Key::from_bytes(section_name(section).as_bytes()),
                Zval::arr(target),
            );
        } else {
            let pairs: ArraySnapshot<(Key, Zval)> =
                target.map_entries_owned(|k, v| (k.clone(), v.clone()));
            for (k, v) in pairs {
                out.set(k, v);
            }
        }
    }
}

// =====================================================================================
// Errors (exif_error_docref)
// =====================================================================================

impl ImageInfo<'_> {
    /// `exif_error_docref`: at most EXIF_MAX_ERRORS messages, and the prefix is
    /// `func(FileName): ` when a FileName was established and `func(): ` when
    /// it was not.
    fn err(&mut self, vm: &mut Vm, level: i64, msg: &str) {
        if crate::mem::overflow_pending() {
            return;
        }
        self.num_errors += 1;
        if self.num_errors > 10 {
            if self.num_errors == 11 {
                let fname = vm.current_function_name();
                vm.error(
                    level,
                    format!("{fname}(): Further exif parsing errors have been suppressed"),
                );
            }
            return;
        }
        let fname = vm.current_function_name();
        match &self.file_name {
            Some(n) => {
                let mut m = fname.into_bytes();
                m.push(b'(');
                m.extend_from_slice(n);
                m.extend_from_slice(b"): ");
                m.extend_from_slice(msg.as_bytes());
                let (file, line) = vm.current_location();
                vm.error_at_bytes(level, &m, file, line);
            }
            None => vm.error(level, format!("{fname}(): {msg}")),
        }
    }
}

// =====================================================================================
// exif_offset_info: a base address plus a valid byte range, in absolute
// buffer coordinates.
// =====================================================================================

#[derive(Clone, Copy)]
struct OffsetInfo {
    /// the buffer index that offset 0 refers to (may be negative: TIFF values
    /// are addressed by absolute file position inside a partial IFD cache)
    base: i64,
    /// first valid buffer index (inclusive)
    valid_start: usize,
    /// one past the last valid buffer index (exclusive)
    valid_end: usize,
}

impl OffsetInfo {
    fn new(base: usize, valid_start: usize, valid_len: usize) -> Self {
        OffsetInfo {
            base: base as i64,
            valid_start,
            valid_end: valid_start + valid_len,
        }
    }

    /// `exif_offset_info_try_get`: the buffer index holding `offset`, when the
    /// whole range is inside the valid window.
    fn try_get(&self, offset: usize, length: usize) -> Option<usize> {
        let start = self.base.checked_add(offset as i64)?;
        if start < 0 {
            return None;
        }
        let start = start as usize;
        let end = start.checked_add(length)?;
        if start < self.valid_start || end > self.valid_end {
            return None;
        }
        Some(start)
    }

    fn contains(&self, start: usize, length: usize) -> bool {
        match start.checked_add(length) {
            Some(end) => start >= self.valid_start && end <= self.valid_end,
            None => false,
        }
    }
}

// =====================================================================================
// maker_note_array
// =====================================================================================

const MN_ORDER_INTEL: i32 = 0;
const MN_ORDER_MOTOROLA: i32 = 1;
const MN_ORDER_NORMAL: i32 = 2;

const MN_OFFSET_NORMAL: i32 = 0;
const MN_OFFSET_MAKER: i32 = 1;

struct MakerNote {
    /// None is REQUIRES_CUSTOM_PARSING
    tag_table: Option<&'static [(u16, &'static str)]>,
    make: Option<&'static [u8]>,
    id_string: Option<&'static [u8]>,
    id_string_len: usize,
    offset: i32,
    byte_order: i32,
    offset_mode: i32,
}

const fn mn(
    tag_table: Option<&'static [(u16, &'static str)]>,
    make: &'static str,
    id_string: Option<&'static [u8]>,
    id_string_len: usize,
    offset: i32,
    byte_order: i32,
    offset_mode: i32,
) -> MakerNote {
    MakerNote {
        tag_table,
        make: Some(make.as_bytes()),
        id_string,
        id_string_len,
        offset,
        byte_order,
        offset_mode,
    }
}

static MAKER_NOTE_ARRAY: &[MakerNote] = &[
    mn(
        Some(TAG_TABLE_VND_CANON),
        "Canon",
        None,
        0,
        0,
        MN_ORDER_INTEL,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_CASIO),
        "CASIO",
        None,
        0,
        0,
        MN_ORDER_MOTOROLA,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_FUJI),
        "FUJIFILM",
        Some(b"FUJIFILM\x0C\x00\x00\x00"),
        12,
        12,
        MN_ORDER_INTEL,
        MN_OFFSET_MAKER,
    ),
    mn(
        Some(TAG_TABLE_VND_NIKON),
        "NIKON",
        Some(b"Nikon\x00\x01\x00"),
        8,
        8,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_NIKON_990),
        "NIKON",
        None,
        0,
        0,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_OLYMPUS),
        "OLYMPUS OPTICAL CO.,LTD",
        Some(b"OLYMP\x00\x01\x00"),
        8,
        8,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_SAMSUNG),
        "SAMSUNG",
        None,
        0,
        0,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_PANASONIC),
        "Panasonic",
        Some(b"Panasonic\x00\x00\x00"),
        12,
        12,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
    // REQUIRES_CUSTOM_PARSING: no tag table
    MakerNote {
        tag_table: None,
        make: Some(b"DJI"),
        id_string: Some(b"[ae_dbg_info:"),
        id_string_len: 13,
        offset: 13,
        byte_order: MN_ORDER_MOTOROLA,
        offset_mode: MN_OFFSET_NORMAL,
    },
    mn(
        Some(TAG_TABLE_VND_DJI),
        "DJI",
        None,
        0,
        0,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_SONY),
        "SONY",
        Some(b"SONY DSC \x00\x00\x00"),
        12,
        12,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_SONY),
        "SONY",
        None,
        0,
        0,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_PENTAX),
        "PENTAX",
        Some(b"AOC\x00"),
        6,
        6,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_MINOLTA),
        "Minolta, KONICA MINOLTA",
        None,
        0,
        0,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_SIGMA),
        "SIGMA, FOVEON",
        Some(b"SIGMA\x00\x00\x00"),
        10,
        10,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_SIGMA),
        "SIGMA, FOVEON",
        Some(b"FOVEON\x00\x00\x00"),
        10,
        10,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_KYOCERA),
        "KYOCERA, CONTAX",
        Some(b"KYOCERA            \x00\x00\x00"),
        22,
        22,
        MN_ORDER_NORMAL,
        MN_OFFSET_MAKER,
    ),
    mn(
        Some(TAG_TABLE_VND_RICOH),
        "RICOH",
        Some(b"Ricoh"),
        5,
        5,
        MN_ORDER_MOTOROLA,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_RICOH),
        "RICOH",
        Some(b"RICOH"),
        5,
        5,
        MN_ORDER_MOTOROLA,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_OLYMPUS),
        "AGFA",
        Some(b"AGFA \x00\x01"),
        8,
        8,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
    mn(
        Some(TAG_TABLE_VND_OLYMPUS),
        "EPSON",
        Some(b"EPSON\x00\x01\x00"),
        8,
        8,
        MN_ORDER_NORMAL,
        MN_OFFSET_NORMAL,
    ),
];

// =====================================================================================
// Reading: php_stream_getc and exif_read_from_stream_file_looped
// =====================================================================================

fn getc(s: &mut Stream, vm: &mut Vm) -> Option<u8> {
    let b = s.read_some(1, vm)?;
    b.first().copied()
}

/// A short read is not an error: the caller compares the count itself.
fn read_looped(s: &mut Stream, n: usize, vm: &mut Vm) -> Vec<u8> {
    s.read_exact_up_to(n, vm).unwrap_or_default()
}

fn file_sections_add(info: &mut ImageInfo, marker: u32, size: usize) -> Option<usize> {
    info.retained_bytes = info.retained_bytes.saturating_add(size.saturating_add(32));
    if info.retained_bytes > 65536 && crate::mem::demand_raw(info.retained_bytes) {
        return None;
    }
    info.file_sections.push((marker, vec![0u8; size]));
    Some(info.file_sections.len() - 1)
}

impl<'a> ImageInfo<'a> {
    fn out(&mut self) -> &mut Stream {
        use std::ops::DerefMut;
        self.infile.as_mut().expect("infile").deref_mut()
    }
}

// =====================================================================================
// JPEG
// =====================================================================================

/// `exif_process_SOFn`: height/width/components out of a SOFn payload.
fn process_sofn(data: &[u8]) -> (usize, usize, u8) {
    let height = jpg_get16(&data[3..]) as usize;
    let width = jpg_get16(&data[5..]) as usize;
    (height, width, data[7])
}

fn is_sofn(marker: u32) -> bool {
    matches!(
        marker,
        0xC0 | 0xC1 | 0xC2 | 0xC3 | 0xC5 | 0xC6 | 0xC7 | 0xC9 | 0xCA | 0xCB | 0xCD | 0xCE | 0xCF
    )
}

impl ImageInfo<'_> {
    fn process_com(&mut self, vm: &mut Vm, value: &[u8]) {
        let length = value.len();
        let tag = 0xFFFEu32; // TAG_COMPUTED_VALUE == -2, truncated to unsigned short
        let name = tagname_key(tag, TAG_TABLE_IFD);
        self.add_tag(
            vm,
            SECTION_COMMENT,
            &name,
            tag,
            TAG_FMT_STRING,
            length - 2,
            Some(&value[2..]),
            length - 2,
        );
    }

    /// `exif_process_IFD_in_JPEG`.
    #[allow(clippy::too_many_arguments)]
    fn process_ifd_in_jpeg(
        &mut self,
        vm: &mut Vm,
        buf: &[u8],
        dir_start: usize,
        oi: &OffsetInfo,
        displacement: usize,
        section_index: usize,
        tag: u32,
    ) -> bool {
        self.sections_found |= FOUND_IFD0;
        if !oi.contains(dir_start, 2) {
            self.err(vm, E::WARNING, "Illegal IFD size");
            return false;
        }
        let num_dir_entries = get16u(&buf[dir_start..], self.motorola_intel);
        let entries_len = num_dir_entries as usize * 12;
        if !oi.contains(dir_start + 2, entries_len) {
            let a = dir_start + 2 - oi.valid_start;
            let b = dir_start + 2 + entries_len - oi.valid_start;
            let c = oi.valid_end - oi.valid_start;
            self.err(
                vm,
                E::WARNING,
                &format!(
                    "Illegal IFD size: x{a:04X} + 2 + x{num_dir_entries:04X}*12 = x{b:04X} > x{c:04X}"
                ),
            );
            return false;
        }
        for de in 0..num_dir_entries as usize {
            let entry = dir_start + 2 + 12 * de;
            if !self.process_ifd_tag(
                vm,
                buf,
                entry,
                oi,
                displacement,
                section_index,
                1,
                tag_table_for(section_index),
            ) {
                return false;
            }
        }
        if section_index == SECTION_THUMBNAIL {
            return true;
        }
        let next = dir_start + 2 + entries_len;
        if !oi.contains(next, 4) {
            return true;
        }
        let mut next_dir_offset = 0;
        if tag != TAG_EXIF_IFD_POINTER && tag != TAG_GPS_IFD_POINTER {
            next_dir_offset = get32u(&buf[next..], self.motorola_intel);
        }
        if next_dir_offset != 0 {
            let Some(next_dir_start) = oi.try_get(next_dir_offset as usize, 0) else {
                self.err(vm, E::WARNING, "Illegal IFD offset");
                return false;
            };
            if self.process_ifd_in_jpeg(
                vm,
                buf,
                next_dir_start,
                oi,
                displacement,
                SECTION_THUMBNAIL,
                0,
            ) {
                if self.thumbnail.filetype != IMAGE_FILETYPE_UNKNOWN
                    && self.thumbnail.size != 0
                    && self.thumbnail.offset != 0
                    && self.read_thumbnail
                {
                    self.thumbnail_extract(vm, buf, oi);
                }
                return true;
            }
            return false;
        }
        true
    }

    /// `exif_thumbnail_extract`.
    fn thumbnail_extract(&mut self, vm: &mut Vm, buf: &[u8], oi: &OffsetInfo) {
        if self.thumbnail.data.is_some() {
            self.err(vm, E::WARNING, "Multiple possible thumbnails");
            return;
        }
        if !self.read_thumbnail {
            return;
        }
        if self.thumbnail.size >= 65536 || self.thumbnail.size == 0 || self.thumbnail.offset == 0 {
            self.err(vm, E::WARNING, "Illegal thumbnail size/offset");
            return;
        }
        let Some(start) = oi.try_get(self.thumbnail.offset as usize, self.thumbnail.size as usize)
        else {
            self.err(vm, E::WARNING, ERROR_THUMBEOF);
            return;
        };
        self.thumbnail.data = Some(buf[start..start + self.thumbnail.size as usize].to_vec());
        self.thumbnail_build();
    }

    /// `exif_process_TIFF_in_JPEG`.
    fn process_tiff_in_jpeg(
        &mut self,
        vm: &mut Vm,
        charbuf: &[u8],
        length: usize,
        displacement: usize,
    ) {
        if length < 2 {
            self.err(vm, E::WARNING, "Missing TIFF alignment marker");
            return;
        }
        if &charbuf[..2] == b"II" {
            self.motorola_intel = 0;
        } else if &charbuf[..2] == b"MM" {
            self.motorola_intel = 1;
        } else {
            self.err(vm, E::WARNING, "Invalid TIFF alignment marker");
            return;
        }
        if length < 8 {
            self.err(vm, E::WARNING, "Invalid TIFF start (1)");
            return;
        }
        let exif_value_2a = get16u(&charbuf[2..], self.motorola_intel);
        let offset_of_ifd = get32u(&charbuf[4..], self.motorola_intel);
        if exif_value_2a != 0x2a || offset_of_ifd < 0x08 {
            self.err(vm, E::WARNING, "Invalid TIFF start (1)");
            return;
        }
        if offset_of_ifd as usize > length {
            self.err(vm, E::WARNING, "Invalid IFD start");
            return;
        }
        self.sections_found |= FOUND_IFD0;
        let oi = OffsetInfo::new(0, 0, length);
        self.process_ifd_in_jpeg(
            vm,
            &charbuf[..length],
            offset_of_ifd as usize,
            &oi,
            displacement,
            SECTION_IFD0,
            0,
        );
        if self.focalplane_x_res != 0.0 {
            self.ccd_width = (self.exif_image_width as f64 * self.focalplane_units
                / self.focalplane_x_res) as f32;
        }
    }

    /// `exif_process_APP1`.
    fn process_app1(&mut self, vm: &mut Vm, charbuf: &[u8], length: usize, displacement: usize) {
        const EXIF_HEADER: &[u8] = b"Exif\x00\x00";
        if length <= 8 || charbuf.len() < 8 || &charbuf[2..8] != EXIF_HEADER {
            self.err(vm, E::WARNING, "Incorrect APP1 Exif Identifier Code");
            return;
        }
        let sub = charbuf[8..].to_vec();
        self.process_tiff_in_jpeg(vm, &sub, length - 8, displacement + 8);
    }

    /// `exif_process_APP12`.
    fn process_app12(&mut self, vm: &mut Vm, buffer: &[u8], length: usize) {
        let b = &buffer[..length.min(buffer.len())];
        let l1 = match b.get(2..) {
            Some(rest) => cstr(rest).len(),
            None => 0,
        };
        if l1 > 0 {
            self.add_tag(
                vm,
                SECTION_APP12,
                "Company",
                0xFFFF, // TAG_NONE
                TAG_FMT_STRING,
                l1,
                Some(&b[2..2 + l1]),
                l1,
            );
            if length > 2 + l1 + 1 {
                let rest = &b[2 + l1 + 1..];
                let l2 = cstr(rest).len();
                self.add_tag(
                    vm,
                    SECTION_APP12,
                    "Info",
                    0xFFFF,
                    TAG_FMT_STRING,
                    l2,
                    Some(&rest[..l2]),
                    l2,
                );
            }
        }
    }

    /// `exif_scan_JPEG_header`; reads straight from `self.infile`.
    fn scan_jpeg_header(&mut self, vm: &mut Vm) -> bool {
        let mut last_marker: u32 = MARKER_PSEUDO;
        let mut comment_correction: i32 = 1;
        loop {
            // The scan retains each section until the image has been read.
            if crate::mem::overflow_pending() {
                return false;
            }
            if last_marker == MARKER_COM && comment_correction != 0 {
                comment_correction = 2;
            }
            let mut marker;
            loop {
                let Some(c) = getc(self.out(), vm) else {
                    self.err(vm, E::WARNING, ERROR_CORRUPT);
                    return false;
                };
                marker = c as u32;
                if last_marker == MARKER_COM && comment_correction > 0 {
                    if marker != 0xFF {
                        marker = 0xff;
                        comment_correction -= 1;
                    } else {
                        last_marker = MARKER_PSEUDO;
                    }
                }
                if marker != 0xff {
                    break;
                }
            }
            if last_marker == MARKER_COM && comment_correction == 0 {
                self.err(
                    vm,
                    E::NOTICE,
                    "Image has corrupt COM section: some software set wrong length information",
                );
            }
            if last_marker == MARKER_COM && comment_correction != 0 {
                return true; // M_EOI: illegal char after COM section
            }
            let fpos = self.out().tell().unwrap_or(0) as usize;
            let Some(lh) = getc(self.out(), vm) else {
                self.err(vm, E::WARNING, ERROR_CORRUPT);
                return false;
            };
            let Some(ll) = getc(self.out(), vm) else {
                self.err(vm, E::WARNING, ERROR_CORRUPT);
                return false;
            };
            let itemlen = ((lh as usize) << 8) | ll as usize;
            if itemlen < 2 {
                self.err(vm, E::WARNING, ERROR_CORRUPT);
                return false;
            }
            let Some(sn) = file_sections_add(self, marker, itemlen) else {
                return false;
            };
            self.file_sections[sn].1[0] = lh;
            self.file_sections[sn].1[1] = ll;
            let rest = {
                let s = self.infile.as_mut().unwrap();
                read_looped(s, itemlen - 2, vm)
            };
            if rest.len() != itemlen - 2 {
                let got = rest.len();
                let want = itemlen - 2;
                self.err(
                    vm,
                    E::WARNING,
                    &format!(
                        "Error reading from file: got=x{got:04X}(={got}) != itemlen-2=x{want:04X}(={want})"
                    ),
                );
                return false;
            }
            self.file_sections[sn].1[2..].copy_from_slice(&rest);
            let data = self.file_sections[sn].1.clone();
            match marker {
                MARKER_SOS => {
                    if self.read_all {
                        let fpos = self.out().tell().unwrap_or(0) as usize;
                        let size = (self.file_size as usize).saturating_sub(fpos);
                        if file_sections_add(self, MARKER_PSEUDO, size).is_none() {
                            return false;
                        }
                        let rest = {
                            let s = self.infile.as_mut().unwrap();
                            read_looped(s, size, vm)
                        };
                        if rest.len() != size {
                            self.err(vm, E::WARNING, ERROR_FILEEOF);
                            return false;
                        }
                    }
                    return true;
                }
                MARKER_EOI => {
                    self.err(vm, E::WARNING, "No image in jpeg!");
                    return (self.sections_found & !FOUND_COMPUTED) != 0;
                }
                MARKER_COM => self.process_com(vm, &data),
                MARKER_EXIF => {
                    if self.sections_found & FOUND_IFD0 == 0 {
                        self.process_app1(vm, &data, itemlen, fpos);
                    }
                }
                MARKER_APP12 => self.process_app12(vm, &data, itemlen),
                m if is_sofn(m) => {
                    if itemlen < 8 {
                        return false;
                    }
                    let (height, width, num_components) = process_sofn(&data);
                    self.width = width as i32;
                    self.height = height as i32;
                    self.is_color = if num_components == 3 { 1 } else { 0 };
                }
                _ => {}
            }
            last_marker = marker;
        }
    }
}

// =====================================================================================
// Thumbnail helpers
// =====================================================================================

impl ImageInfo<'_> {
    /// `exif_scan_thumbnail`.
    fn scan_thumbnail(&mut self, vm: &mut Vm) -> bool {
        let data = match &self.thumbnail.data {
            Some(d) => d.clone(),
            None => return false,
        };
        let size = self.thumbnail.size as usize;
        if data.len() < 4 || size < 4 {
            return false;
        }
        if &data[..3] != b"\xFF\xD8\xFF" {
            if self.thumbnail.width == 0 && self.thumbnail.height == 0 {
                self.err(vm, E::WARNING, "Thumbnail is not a JPEG image");
            }
            return false;
        }
        let mut length: usize = 2;
        let mut pos: usize = 0;
        loop {
            pos += length;
            if pos >= size {
                return false;
            }
            let mut c = data[pos];
            pos += 1;
            if pos >= size {
                return false;
            }
            if c != 0xFF {
                return false;
            }
            let mut n = 8;
            loop {
                c = data[pos];
                pos += 1;
                if c != 0xFF || n == 0 {
                    break;
                }
                n -= 1;
                if pos + 3 >= size {
                    return false;
                }
            }
            if c == 0xFF {
                return false;
            }
            let marker = c as u32;
            if pos >= size {
                return false;
            }
            if pos + 2 > data.len() {
                return false;
            }
            length = jpg_get16(&data[pos..]) as usize;
            if length > size || pos >= size - length {
                return false;
            }
            if is_sofn(marker) {
                if length < 8 || size - 8 < pos {
                    return false;
                }
                let (height, width, _) = process_sofn(&data[pos..]);
                self.thumbnail.height = height as u64;
                self.thumbnail.width = width as u64;
                return true;
            }
            if marker == MARKER_SOS || marker == MARKER_EOI {
                self.err(vm, E::WARNING, "Could not compute size of thumbnail");
                return false;
            }
        }
    }

    /// `exif_ifd_make_value`: serialise one tag's value with the target byte
    /// order.
    fn ifd_make_value(&self, d: &IData, motorola: i32) -> Vec<u8> {
        let byte_count = PHP_TIFF_BYTES_PER_FORMAT[d.format as usize] * d.length;
        let mut out = vec![0u8; byte_count.max(4)];
        if d.length == 0 {
            return out;
        }
        if d.format == TAG_FMT_UNDEFINED
            || d.format == TAG_FMT_STRING
            || (byte_count > 1 && (d.format == TAG_FMT_BYTE || d.format == TAG_FMT_SBYTE))
        {
            if let IVal::S(s) = &d.val {
                let n = byte_count.min(s.len());
                out[..n].copy_from_slice(&s[..n]);
            }
            return out;
        }
        match d.format {
            TAG_FMT_BYTE => {
                if let IVal::S(s) = &d.val {
                    out[0] = s.first().copied().unwrap_or(0);
                }
            }
            TAG_FMT_SBYTE => {
                if let IVal::S(s) = &d.val {
                    out[0] = s.first().copied().unwrap_or(0);
                }
            }
            _ => {
                let mut p = 0;
                for i in 0..d.length {
                    match (&d.val, d.format) {
                        (IVal::U(u), TAG_FMT_USHORT) => {
                            set16u(&mut out[p..], u[i], motorola);
                            p += 2;
                        }
                        (IVal::U(u), TAG_FMT_ULONG) => {
                            set32u(&mut out[p..], u[i] as u64, motorola);
                            p += 4;
                        }
                        (IVal::I(v), TAG_FMT_SSHORT) => {
                            set16u(&mut out[p..], v[i] as u32, motorola);
                            p += 2;
                        }
                        (IVal::I(v), TAG_FMT_SLONG) => {
                            set32u(&mut out[p..], v[i] as u32 as u64, motorola);
                            p += 4;
                        }
                        // the C code has num/den transposed between these two
                        (IVal::SR(sr), TAG_FMT_URATIONAL) => {
                            set32u(&mut out[p..], sr[i].0 as u32 as u64, motorola);
                            set32u(&mut out[p + 4..], sr[i].1 as u32 as u64, motorola);
                            p += 8;
                        }
                        (IVal::UR(ur), TAG_FMT_SRATIONAL) => {
                            set32u(&mut out[p..], ur[i].0 as u64, motorola);
                            set32u(&mut out[p + 4..], ur[i].1 as u64, motorola);
                            p += 8;
                        }
                        (IVal::F(f), TAG_FMT_SINGLE) => {
                            out[p..p + 4].copy_from_slice(&f[i].to_le_bytes());
                            p += 4;
                        }
                        (IVal::D(dd), TAG_FMT_DOUBLE) => {
                            out[p..p + 8].copy_from_slice(&dd[i].to_le_bytes());
                            p += 8;
                        }
                        _ => {}
                    }
                }
            }
        }
        out
    }

    /// `exif_thumbnail_build`.
    fn thumbnail_build(&mut self) {
        if crate::mem::overflow_pending()
            || !self.read_thumbnail
            || self.thumbnail.offset == 0
            || self.thumbnail.size == 0
        {
            return;
        }
        match self.thumbnail.filetype {
            IMAGE_FILETYPE_TIFF_II | IMAGE_FILETYPE_TIFF_MM => {}
            _ => return,
        }
        let motorola = self.motorola_intel;
        let count = self.info_list[SECTION_THUMBNAIL].len();
        let mut new_size: usize = 8 + 2 + count * 12 + 4;
        for d in &self.info_list[SECTION_THUMBNAIL] {
            let byte_count = PHP_TIFF_BYTES_PER_FORMAT[d.format as usize] * d.length;
            if byte_count > 4 {
                new_size += byte_count;
            }
        }
        let new_move = new_size;
        let old = self.thumbnail.data.take().unwrap_or_default();
        let old_len = old.len();
        if crate::mem::demand_raw(old_len + new_size) {
            return;
        }
        let mut data = vec![0u8; old_len + new_size];
        data[new_move..new_move + old_len].copy_from_slice(&old);
        self.thumbnail.size += new_size as u64;

        if motorola != 0 {
            data[..8].copy_from_slice(b"MM\x00\x2a\x00\x00\x00\x08");
        } else {
            data[..8].copy_from_slice(b"II\x2a\x00\x08\x00\x00\x00");
        }
        set16u(&mut data[8..], count as u32, motorola);
        let mut new_data = 10usize;
        let mut new_value = new_size;
        for d in &self.info_list[SECTION_THUMBNAIL] {
            let byte_count = PHP_TIFF_BYTES_PER_FORMAT[d.format as usize] * d.length;
            if d.tag as u32 == TAG_STRIP_OFFSETS || d.tag as u32 == TAG_JPEG_INTERCHANGE_FORMAT {
                set16u(&mut data[new_data..], d.tag as u32, motorola);
                set16u(&mut data[new_data + 2..], TAG_FMT_ULONG, motorola);
                set32u(&mut data[new_data + 4..], 1, motorola);
                set32u(&mut data[new_data + 8..], new_move as u64, motorola);
            } else {
                set16u(&mut data[new_data..], d.tag as u32, motorola);
                set16u(&mut data[new_data + 2..], d.format, motorola);
                set32u(&mut data[new_data + 4..], d.length as u64, motorola);
                let value = self.ifd_make_value(d, motorola);
                if byte_count <= 4 {
                    let n = 4.min(value.len());
                    data[new_data + 8..new_data + 8 + n].copy_from_slice(&value[..n]);
                } else {
                    set32u(&mut data[new_data + 8..], new_value as u64, motorola);
                    let n = byte_count.min(value.len());
                    let end = (new_value + n).min(data.len());
                    data[new_value..end].copy_from_slice(&value[..end - new_value]);
                    new_value += byte_count;
                }
            }
            new_data += 12;
        }
        for b in data[new_data..new_data + 4].iter_mut() {
            *b = 0;
        }
        self.thumbnail.data = Some(data);
    }
}

// =====================================================================================
// TIFF
// =====================================================================================

impl ImageInfo<'_> {
    /// `exif_process_IFD_in_TIFF`.
    fn process_ifd_in_tiff(&mut self, vm: &mut Vm, dir_offset: u64, section_index: usize) -> bool {
        if crate::mem::overflow_pending() {
            return false;
        }
        if crate::mem::overflow_pending() {
            return false;
        }
        self.ifd_count += 1;
        if self.ifd_count > MAX_IFD_TAGS {
            return false;
        }
        if self.ifd_nesting_level > MAX_IFD_NESTING_LEVEL {
            return false;
        }
        self.ifd_nesting_level += 1;
        let r = self.process_ifd_in_tiff_impl(vm, dir_offset, section_index);
        self.ifd_nesting_level -= 1;
        r
    }

    /// `exif_process_IFD_in_TIFF_impl`.
    fn process_ifd_in_tiff_impl(
        &mut self,
        vm: &mut Vm,
        dir_offset: u64,
        section_index: usize,
    ) -> bool {
        let tag_table = tag_table_for(section_index);
        let file_size = self.file_size;
        let dir_offset = dir_offset as usize;
        if !(file_size >= 2 && file_size as usize - 2 >= dir_offset) {
            self.err(
                vm,
                E::WARNING,
                &format!(
                    "Error in TIFF: filesize(x{:04X}) less than start of IFD dir(x{:04X})",
                    file_size,
                    dir_offset + 2
                ),
            );
            return false;
        }
        let Some(sn) = file_sections_add(self, MARKER_PSEUDO, 2) else {
            return false;
        };
        self.out().seek(dir_offset as i64, 0, vm);
        let head = {
            let s = self.infile.as_mut().unwrap();
            read_looped(s, 2, vm)
        };
        if head.len() != 2 {
            return false;
        }
        self.file_sections[sn].1[..2].copy_from_slice(&head);
        let num_entries = get16u(&head, self.motorola_intel) as usize;
        let dir_size = 2 + 12 * num_entries + 4;
        if !(file_size as usize >= dir_size && file_size as usize - dir_size >= dir_offset) {
            self.err(
                vm,
                E::WARNING,
                &format!(
                    "Error in TIFF: filesize(x{:04X}) less than size of IFD dir(x{:04X})",
                    file_size,
                    dir_offset + dir_size
                ),
            );
            return false;
        }
        self.file_sections[sn].1.resize(dir_size, 0);
        let rest = {
            let s = self.infile.as_mut().unwrap();
            read_looped(s, dir_size - 2, vm)
        };
        if rest.len() != dir_size - 2 {
            return false;
        }
        self.file_sections[sn].1[2..].copy_from_slice(&rest);
        let next_offset = get32u(
            &self.file_sections[sn].1[dir_size - 4..],
            self.motorola_intel,
        ) as u64;

        // Pass 1: how long is the IFD, including values stored after it?
        let mut ifd_size = dir_size;
        // `entry_value` lives across iterations in C: a format the switch does
        // not handle keeps the previous entry's value
        let mut entry_value: u64 = 0;
        for i in 0..num_entries {
            let entry = 2 + i * 12;
            let data = self.file_sections[sn].1.clone();
            let entry_tag = get16u(&data[entry..], self.motorola_intel);
            let mut entry_type = get16u(&data[entry + 2..], self.motorola_intel);
            if entry_type > NUM_FORMATS {
                let name = tagname_debug(entry_tag, tag_table);
                self.err(
                    vm,
                    E::NOTICE,
                    &format!(
                        "Read from TIFF: tag(0x{entry_tag:04X},{name:>12}): Illegal format code 0x{entry_type:04X}, switching to BYTE"
                    ),
                );
                entry_type = TAG_FMT_BYTE;
            }
            let entry_length = get32u(&data[entry + 4..], self.motorola_intel) as usize
                * php_tiff_bytes_per_entry(entry_type);
            if entry_length <= 4 {
                match entry_type {
                    TAG_FMT_USHORT => {
                        entry_value = get16u(&data[entry + 8..], self.motorola_intel) as u64
                    }
                    TAG_FMT_SSHORT => {
                        entry_value = get16s(&data[entry + 8..], self.motorola_intel) as i64 as u64
                    }
                    TAG_FMT_ULONG => {
                        entry_value = get32u(&data[entry + 8..], self.motorola_intel) as u64
                    }
                    TAG_FMT_SLONG => {
                        entry_value = get32s(&data[entry + 8..], self.motorola_intel) as i64 as u64
                    }
                    _ => {}
                }
                match entry_tag {
                    TAG_IMAGEWIDTH | TAG_COMP_IMAGE_WIDTH => self.width = entry_value as i32,
                    TAG_IMAGEHEIGHT | TAG_COMP_IMAGE_HEIGHT => self.height = entry_value as i32,
                    TAG_PHOTOMETRIC_INTERPRETATION => match entry_value {
                        PMI_BLACK_IS_ZERO | PMI_WHITE_IS_ZERO | PMI_TRANSPARENCY_MASK => {
                            self.is_color = 0
                        }
                        PMI_RGB | PMI_PALETTE_COLOR | PMI_SEPARATED | PMI_YCBCR | PMI_CIELAB => {
                            self.is_color = 1
                        }
                        _ => {}
                    },
                    _ => {}
                }
            } else {
                let entry_offset = get32u(&data[entry + 8..], self.motorola_intel) as usize;
                // only extend when the value sits right after the current IFD
                if entry_offset + entry_length > dir_offset + ifd_size
                    && entry_offset == dir_offset + ifd_size
                {
                    ifd_size = entry_offset + entry_length - dir_offset;
                }
            }
        }

        if !(file_size as usize >= self.file_sections[sn].1.len()
            && file_size as usize - self.file_sections[sn].1.len() >= dir_offset)
        {
            self.err(
                vm,
                E::WARNING,
                &format!(
                    "Error in TIFF: filesize(x{:04X}) less than size of IFD(x{:04X})",
                    file_size,
                    dir_offset + self.file_sections[sn].1.len()
                ),
            );
            return false;
        }
        if ifd_size > dir_size {
            if file_size < ifd_size as u64 || dir_offset > file_size as usize - ifd_size {
                self.err(
                    vm,
                    E::WARNING,
                    &format!(
                        "Error in TIFF: filesize(x{:04X}) less than size of IFD(x{:04X} + x{:04X})",
                        file_size, dir_offset, ifd_size
                    ),
                );
                return false;
            }
            self.file_sections[sn].1.resize(ifd_size, 0);
            let tail = {
                let s = self.infile.as_mut().unwrap();
                read_looped(s, ifd_size - dir_size, vm)
            };
            if tail.len() == ifd_size - dir_size {
                self.file_sections[sn].1[dir_size..].copy_from_slice(&tail);
            }
        }

        // Pass 2: process the tags.
        for i in 0..num_entries {
            let entry = 2 + i * 12;
            let data = self.file_sections[sn].1.clone();
            let entry_tag = get16u(&data[entry..], self.motorola_intel);
            if matches!(
                entry_tag,
                TAG_EXIF_IFD_POINTER | TAG_INTEROP_IFD_POINTER | TAG_GPS_IFD_POINTER | TAG_SUB_IFD
            ) {
                let sub_section_index = match entry_tag {
                    TAG_EXIF_IFD_POINTER => {
                        self.sections_found |= FOUND_EXIF;
                        SECTION_EXIF
                    }
                    TAG_GPS_IFD_POINTER => {
                        self.sections_found |= FOUND_GPS;
                        SECTION_GPS
                    }
                    TAG_INTEROP_IFD_POINTER => {
                        self.sections_found |= FOUND_INTEROP;
                        SECTION_INTEROP
                    }
                    _ => {
                        self.sections_found |= FOUND_THUMBNAIL;
                        SECTION_THUMBNAIL
                    }
                };
                let entry_offset = get32u(&data[entry + 8..], self.motorola_intel) as u64;
                self.process_ifd_in_tiff(vm, entry_offset, sub_section_index);
                if section_index != SECTION_THUMBNAIL
                    && entry_tag == TAG_SUB_IFD
                    && self.thumbnail.filetype != IMAGE_FILETYPE_UNKNOWN
                    && self.thumbnail.size != 0
                    && self.thumbnail.offset != 0
                    && self.read_thumbnail
                    && self.thumbnail.data.is_none()
                    && !self.read_tiff_thumbnail(vm)
                {
                    return false;
                }
            } else {
                // TIFF offsets are absolute file positions: buffer index 0 is
                // file position `dir_offset`, so the base is negative
                let oi = OffsetInfo {
                    base: -(dir_offset as i64),
                    valid_start: 0,
                    valid_end: ifd_size,
                };
                let data = self.file_sections[sn].1.clone();
                if !self.process_ifd_tag(vm, &data, entry, &oi, 0, section_index, 0, tag_table) {
                    return false;
                }
            }
        }
        if next_offset != 0 && section_index != SECTION_THUMBNAIL {
            self.process_ifd_in_tiff(vm, next_offset, SECTION_THUMBNAIL);
            if self.thumbnail.data.is_none()
                && self.thumbnail.offset != 0
                && self.thumbnail.size != 0
                && self.read_thumbnail
                && !self.read_tiff_thumbnail(vm)
            {
                return false;
            }
        }
        true
    }

    fn read_tiff_thumbnail(&mut self, vm: &mut Vm) -> bool {
        let offset = self.thumbnail.offset;
        let size = self.thumbnail.size;
        if size > self.file_size || offset > self.file_size - size {
            self.err(vm, E::WARNING, ERROR_THUMBEOF);
            return true;
        }
        if crate::mem::overflow_pending() || crate::mem::demand_raw(size as usize) {
            return false;
        }
        self.out().seek(offset as i64, 0, vm);
        let data = read_looped(self.out(), size as usize, vm);
        if crate::mem::overflow_pending() {
            return false;
        }
        if data.len() as u64 != size {
            self.err(vm, E::WARNING, ERROR_THUMBEOF);
        } else {
            self.thumbnail.data = Some(data);
            self.thumbnail_build();
        }
        !crate::mem::overflow_pending()
    }
}

fn php_tiff_bytes_per_entry(format: u32) -> usize {
    PHP_TIFF_BYTES_PER_FORMAT
        .get(format as usize)
        .copied()
        .unwrap_or(0)
}

// =====================================================================================
// IFD tags
// =====================================================================================

impl ImageInfo<'_> {
    /// `exif_process_IFD_TAG`.
    #[allow(clippy::too_many_arguments)]
    fn process_ifd_tag(
        &mut self,
        vm: &mut Vm,
        buf: &[u8],
        dir_entry: usize,
        oi: &OffsetInfo,
        displacement: usize,
        section_index: usize,
        read_next_ifd: i32,
        tag_table: &'static [(u16, &'static str)],
    ) -> bool {
        if crate::mem::overflow_pending() {
            return false;
        }
        if crate::mem::overflow_pending() {
            return false;
        }
        self.ifd_count += 1;
        if self.ifd_count > MAX_IFD_TAGS {
            self.err(
                vm,
                E::WARNING,
                "corrupt EXIF header: maximum IFD tag count reached",
            );
            return false;
        }
        if self.ifd_nesting_level > MAX_IFD_NESTING_LEVEL {
            self.err(
                vm,
                E::WARNING,
                "corrupt EXIF header: maximum directory nesting level reached",
            );
            return false;
        }
        self.ifd_nesting_level += 1;
        let r = self.process_ifd_tag_impl(
            vm,
            buf,
            dir_entry,
            oi,
            displacement,
            section_index,
            read_next_ifd,
            tag_table,
        );
        self.ifd_nesting_level -= 1;
        r
    }

    /// `exif_process_IFD_TAG_impl`.
    #[allow(clippy::too_many_arguments)]
    fn process_ifd_tag_impl(
        &mut self,
        vm: &mut Vm,
        buf: &[u8],
        dir_entry: usize,
        oi: &OffsetInfo,
        displacement: usize,
        section_index: usize,
        read_next_ifd: i32,
        tag_table: &'static [(u16, &'static str)],
    ) -> bool {
        let motorola = self.motorola_intel;
        let entry = &buf[dir_entry..];
        let tag = get16u(entry, motorola);
        let mut format = get16u(&entry[2..], motorola);
        let components = get32u(&entry[4..], motorola);

        if format == 0 || format > NUM_FORMATS {
            let name = tagname_debug(tag, tag_table);
            self.err(
                vm,
                E::WARNING,
                &format!(
                    "Process tag(x{tag:04X}={name}): Illegal format code 0x{format:04X}, suppose BYTE"
                ),
            );
            format = TAG_FMT_BYTE;
        }

        let byte_count_signed = components as i64 * php_tiff_bytes_per_entry(format) as i64;
        if byte_count_signed < 0 || byte_count_signed > i32::MAX as i64 {
            let name = tagname_debug(tag, tag_table);
            self.err(
                vm,
                E::WARNING,
                &format!("Process tag(x{tag:04X}={name}): Illegal byte_count"),
            );
            return false;
        }
        let byte_count = byte_count_signed as usize;

        // `value_ptr` is either a window into `buf` or bytes read from the file.
        let owned: Vec<u8>;
        let value: &[u8];
        let file_size = self.file_size as usize;
        if byte_count > 4 {
            let offset_val = get32u(&entry[8..], motorola) as usize;
            if let Some(p) = oi.try_get(offset_val, byte_count)
                && p + byte_count <= buf.len()
            {
                value = &buf[p..p + byte_count];
                return self.process_ifd_tag_value(
                    vm,
                    buf,
                    value,
                    tag,
                    format,
                    byte_count,
                    oi,
                    displacement,
                    section_index,
                    read_next_ifd,
                    tag_table,
                );
            }
            if byte_count > file_size
                || offset_val > file_size - byte_count
                || (self.file_type != IMAGE_FILETYPE_TIFF_II
                    && self.file_type != IMAGE_FILETYPE_TIFF_MM
                    && self.file_type != IMAGE_FILETYPE_JPEG)
            {
                let name = tagname_debug(tag, tag_table);
                // `offset_val+byte_count` is an unsigned int addition in C
                let sum = (offset_val as u32).wrapping_add(byte_count as u32);
                self.err(
                    vm,
                    E::WARNING,
                    &format!(
                        "Process tag(x{tag:04X}={name}): Illegal pointer offset(x{offset_val:04X} + x{byte_count:04X} = x{sum:04X} > x{file_size:04X})"
                    ),
                );
                return false;
            }
            let fpos = self.out().tell().unwrap_or(0) as i64;
            self.out().seek((displacement + offset_val) as i64, 0, vm);
            let fgot = self.out().tell().unwrap_or(0) as usize;
            if fgot != displacement + offset_val {
                self.err(
                    vm,
                    E::WARNING,
                    &format!(
                        "Wrong file pointer: 0x{fgot:08X} != 0x{:08X}",
                        displacement + offset_val
                    ),
                );
                return false;
            }
            owned = {
                let s = self.infile.as_mut().unwrap();
                read_looped(s, byte_count, vm)
            };
            self.out().seek(fpos, 0, vm);
            if owned.len() != byte_count {
                self.err(vm, E::WARNING, ERROR_FILEEOF);
                return false;
            }
            self.process_ifd_tag_value(
                vm,
                buf,
                &owned,
                tag,
                format,
                byte_count,
                oi,
                displacement,
                section_index,
                read_next_ifd,
                tag_table,
            )
        } else {
            // C points at dir_entry+8 and still reads four bytes out of it,
            // even when byte_count is smaller (e.g. a BYTE IFD pointer).
            let end = entry.len().min(12);
            let short = [0u8; 4];
            let inline = if end >= 8 { &entry[8..end] } else { &short[..] };
            self.process_ifd_tag_value(
                vm,
                buf,
                inline,
                tag,
                format,
                byte_count,
                oi,
                displacement,
                section_index,
                read_next_ifd,
                tag_table,
            )
        }
    }

    /// The body of `exif_process_IFD_TAG_impl` once `value_ptr` is resolved.
    #[allow(clippy::too_many_arguments)]
    fn process_ifd_tag_value(
        &mut self,
        vm: &mut Vm,
        buf: &[u8],
        value_ptr: &[u8],
        tag: u32,
        format: u32,
        byte_count: usize,
        oi: &OffsetInfo,
        displacement: usize,
        section_index: usize,
        read_next_ifd: i32,
        tag_table: &'static [(u16, &'static str)],
    ) -> bool {
        let motorola = self.motorola_intel;
        // exif_iif_add_tag passes the component count, not the byte count
        let components = (byte_count / php_tiff_bytes_per_entry(format).max(1)) as u32;

        self.sections_found |= FOUND_ANY_TAG;

        if section_index == SECTION_THUMBNAIL {
            if self.thumbnail.data.is_none() {
                if byte_count == 0 {
                    let name = tagname_debug(tag, tag_table);
                    self.err(
                        vm,
                        E::WARNING,
                        &format!("Process tag(x{tag:04X}={name}): Cannot be empty"),
                    );
                    return false;
                }
                match tag {
                    TAG_IMAGEWIDTH | TAG_COMP_IMAGE_WIDTH => {
                        self.thumbnail.width = convert_any_to_int(
                            value_ptr,
                            rewrite_tag_format_to_unsigned(format),
                            motorola,
                        )
                    }
                    TAG_IMAGEHEIGHT | TAG_COMP_IMAGE_HEIGHT => {
                        self.thumbnail.height = convert_any_to_int(
                            value_ptr,
                            rewrite_tag_format_to_unsigned(format),
                            motorola,
                        )
                    }
                    TAG_STRIP_OFFSETS | TAG_JPEG_INTERCHANGE_FORMAT => {
                        self.thumbnail.offset = convert_any_to_int(
                            value_ptr,
                            rewrite_tag_format_to_unsigned(format),
                            motorola,
                        )
                    }
                    TAG_STRIP_BYTE_COUNTS => {
                        self.thumbnail.filetype = if self.file_type == IMAGE_FILETYPE_TIFF_II
                            || self.file_type == IMAGE_FILETYPE_TIFF_MM
                        {
                            self.file_type
                        } else {
                            IMAGE_FILETYPE_TIFF_MM
                        };
                        self.thumbnail.size = convert_any_to_int(
                            value_ptr,
                            rewrite_tag_format_to_unsigned(format),
                            motorola,
                        )
                    }
                    TAG_JPEG_INTERCHANGE_FORMAT_LEN
                        if self.thumbnail.filetype == IMAGE_FILETYPE_UNKNOWN =>
                    {
                        self.thumbnail.filetype = IMAGE_FILETYPE_JPEG;
                        self.thumbnail.size = convert_any_to_int(
                            value_ptr,
                            rewrite_tag_format_to_unsigned(format),
                            motorola,
                        );
                    }
                    _ => {}
                }
            }
        } else if section_index == SECTION_IFD0 || section_index == SECTION_EXIF {
            match tag {
                TAG_COPYRIGHT => {
                    if byte_count > 1 {
                        let length = cstr(&value_ptr[..byte_count]).len();
                        if length > 0 {
                            if length < byte_count - 1 {
                                self.copyright_photographer =
                                    Some(cstr(&value_ptr[..byte_count]).to_vec());
                                self.copyright_editor =
                                    Some(value_ptr[length + 1..byte_count].to_vec());
                                let mut c = self.copyright_photographer.clone().unwrap_or_default();
                                c.extend_from_slice(b", ");
                                c.extend_from_slice(
                                    &self.copyright_editor.clone().unwrap_or_default(),
                                );
                                self.copyright = Some(c);
                            } else {
                                self.copyright = Some(value_ptr[..byte_count].to_vec());
                            }
                        }
                    }
                }
                TAG_USERCOMMENT => {
                    self.user_comment = None;
                    self.user_comment_encoding = None;
                    self.user_comment_length = self.process_user_comment(value_ptr, byte_count);
                }
                TAG_XP_TITLE | TAG_XP_COMMENTS | TAG_XP_AUTHOR | TAG_XP_KEYWORDS
                | TAG_XP_SUBJECT => {
                    self.sections_found |= FOUND_WINXP;
                    let v = self.process_unicode(value_ptr, byte_count);
                    self.xp_fields.push((tag as u16, v));
                }
                TAG_FNUMBER => {
                    if byte_count == 0 {
                        let name = tagname_debug(tag, tag_table);
                        self.err(
                            vm,
                            E::WARNING,
                            &format!("Process tag(x{tag:04X}={name}): Cannot be empty"),
                        );
                        return false;
                    }
                    self.aperture_f_number = convert_any_format(value_ptr, format, motorola) as f32;
                }
                TAG_APERTURE | TAG_MAX_APERTURE => {
                    if self.aperture_f_number == 0.0 {
                        if byte_count == 0 {
                            let name = tagname_debug(tag, tag_table);
                            self.err(
                                vm,
                                E::WARNING,
                                &format!("Process tag(x{tag:04X}={name}): Cannot be empty"),
                            );
                            return false;
                        }
                        self.aperture_f_number = (convert_any_format(value_ptr, format, motorola)
                            * std::f64::consts::LN_2
                            * 0.5)
                            .exp() as f32;
                    }
                }
                TAG_SHUTTERSPEED => {
                    if self.exposure_time == 0.0 {
                        if byte_count == 0 {
                            let name = tagname_debug(tag, tag_table);
                            self.err(
                                vm,
                                E::WARNING,
                                &format!("Process tag(x{tag:04X}={name}): Cannot be empty"),
                            );
                            return false;
                        }
                        self.exposure_time = (-convert_any_format(value_ptr, format, motorola)
                            * std::f64::consts::LN_2)
                            .exp() as f32;
                    }
                }
                TAG_EXPOSURETIME => self.exposure_time = -1.0,
                TAG_COMP_IMAGE_WIDTH => {
                    if byte_count == 0 {
                        let name = tagname_debug(tag, tag_table);
                        self.err(
                            vm,
                            E::WARNING,
                            &format!("Process tag(x{tag:04X}={name}): Cannot be empty"),
                        );
                        return false;
                    }
                    self.exif_image_width = convert_any_to_int(
                        value_ptr,
                        rewrite_tag_format_to_unsigned(format),
                        motorola,
                    );
                }
                TAG_FOCALPLANE_X_RES => {
                    if byte_count == 0 {
                        let name = tagname_debug(tag, tag_table);
                        self.err(
                            vm,
                            E::WARNING,
                            &format!("Process tag(x{tag:04X}={name}): Cannot be empty"),
                        );
                        return false;
                    }
                    self.focalplane_x_res = convert_any_format(value_ptr, format, motorola);
                }
                TAG_SUBJECT_DISTANCE => {
                    if byte_count == 0 {
                        let name = tagname_debug(tag, tag_table);
                        self.err(
                            vm,
                            E::WARNING,
                            &format!("Process tag(x{tag:04X}={name}): Cannot be empty"),
                        );
                        return false;
                    }
                    self.distance = convert_any_format(value_ptr, format, motorola) as f32;
                }
                TAG_FOCALPLANE_RESOLUTION_UNIT => {
                    if byte_count == 0 {
                        let name = tagname_debug(tag, tag_table);
                        self.err(
                            vm,
                            E::WARNING,
                            &format!("Process tag(x{tag:04X}={name}): Cannot be empty"),
                        );
                        return false;
                    }
                    match convert_any_to_int(value_ptr, format, motorola) {
                        1 => self.focalplane_units = 25.4,
                        2 => self.focalplane_units = 25.4,
                        3 => self.focalplane_units = 10.0,
                        4 => self.focalplane_units = 1.0,
                        5 => self.focalplane_units = 0.001,
                        _ => {}
                    }
                }
                TAG_SUB_IFD => {
                    if format == TAG_FMT_IFD {
                        self.err(vm, E::NOTICE, "Skip SUB IFD");
                    }
                }
                TAG_MAKE => self.make = Some(value_ptr[..byte_count].to_vec()),
                TAG_MODEL => self.model = Some(value_ptr[..byte_count].to_vec()),
                TAG_MAKER_NOTE => {
                    // The MakerNote parser does pointer arithmetic on
                    // value_ptr; map it back onto whichever buffer holds it.
                    let base = buf.as_ptr() as usize;
                    let vp = value_ptr.as_ptr() as usize;
                    let inside = vp >= base && vp + value_ptr.len() <= base + buf.len();
                    let (mkbuf, voff): (&[u8], usize) = if inside {
                        (buf, vp - base)
                    } else {
                        (value_ptr, 0)
                    };
                    if !self.process_ifd_in_makernote(vm, mkbuf, voff, byte_count, oi, displacement)
                    {
                        return false;
                    }
                }
                TAG_EXIF_IFD_POINTER | TAG_GPS_IFD_POINTER | TAG_INTEROP_IFD_POINTER
                    if read_next_ifd != 0 =>
                {
                    if byte_count == 0 {
                        let name = tagname_debug(tag, tag_table);
                        self.err(
                            vm,
                            E::WARNING,
                            &format!("Process tag(x{tag:04X}={name}): Cannot be empty"),
                        );
                        return false;
                    }
                    let sub_section_index = match tag {
                        TAG_EXIF_IFD_POINTER => {
                            self.sections_found |= FOUND_EXIF;
                            SECTION_EXIF
                        }
                        TAG_GPS_IFD_POINTER => {
                            self.sections_found |= FOUND_GPS;
                            SECTION_GPS
                        }
                        _ => {
                            self.sections_found |= FOUND_INTEROP;
                            SECTION_INTEROP
                        }
                    };
                    let offset_val = get32u(value_ptr, motorola) as usize;
                    let Some(subdir_start) = oi.try_get(offset_val, 0) else {
                        self.err(vm, E::WARNING, "Illegal IFD Pointer");
                        return false;
                    };
                    if !self.process_ifd_in_jpeg(
                        vm,
                        buf,
                        subdir_start,
                        oi,
                        displacement,
                        sub_section_index,
                        tag,
                    ) {
                        return false;
                    }
                }
                _ => {}
            }
        }

        let name = tagname_key(tag, tag_table);
        self.add_tag(
            vm,
            section_index,
            &name,
            tag,
            format,
            components as usize,
            Some(value_ptr),
            byte_count,
        );
        true
    }

    /// `exif_process_user_comment`.
    fn process_user_comment(&mut self, value: &[u8], mut byte_count: usize) -> usize {
        let mut sz = value;
        if byte_count >= 8 {
            if sz.starts_with(b"UNICODE\0") {
                self.user_comment_encoding = Some(sz[..8].to_vec());
                sz = &sz[8..];
                byte_count -= 8;
                let decode = if byte_count >= 2 && sz.starts_with(b"\xFE\xFF") {
                    sz = &sz[2..];
                    byte_count -= 2;
                    b"UCS-2BE".to_vec()
                } else if byte_count >= 2 && sz.starts_with(b"\xFF\xFE") {
                    sz = &sz[2..];
                    byte_count -= 2;
                    b"UCS-2LE".to_vec()
                } else if self.motorola_intel != 0 {
                    self.decode_unicode_be.clone()
                } else {
                    self.decode_unicode_le.clone()
                };
                match convert_bytes(&self.encode_unicode, &decode, &sz[..byte_count]) {
                    Some(v) => {
                        let n = v.len();
                        self.user_comment = Some(v);
                        return n;
                    }
                    None => {
                        let v = sz[..byte_count].to_vec();
                        let n = byte_count + 1;
                        self.user_comment = Some(v);
                        return n;
                    }
                }
            } else if sz.starts_with(b"ASCII\0\0\0") {
                self.user_comment_encoding = Some(sz[..8].to_vec());
                sz = &sz[8..];
                byte_count -= 8;
            } else if sz.starts_with(b"JIS\0\0\0\0\0") {
                self.user_comment_encoding = Some(sz[..8].to_vec());
                sz = &sz[8..];
                byte_count -= 8;
                let decode = if self.motorola_intel != 0 {
                    self.decode_jis_be.clone()
                } else {
                    self.decode_jis_le.clone()
                };
                match convert_bytes(&self.encode_jis, &decode, &sz[..byte_count]) {
                    Some(v) => {
                        let n = v.len();
                        self.user_comment = Some(v);
                        return n;
                    }
                    None => {
                        let v = sz[..byte_count].to_vec();
                        let n = byte_count + 1;
                        self.user_comment = Some(v);
                        return n;
                    }
                }
            } else if sz.starts_with(b"\0\0\0\0\0\0\0\0") {
                self.user_comment_encoding = Some(b"UNDEFINED".to_vec());
                sz = &sz[8..];
                byte_count -= 8;
            }
        }

        // Olympus pads with trailing spaces
        let mut sz = sz[..byte_count].to_vec();
        if byte_count > 0 {
            let mut a = byte_count - 1;
            while a > 0 && sz[a] == b' ' {
                sz[a] = 0;
                a -= 1;
            }
        }
        let n = cstr(&sz).len();
        let s = sz[..n].to_vec();
        self.user_comment = Some(s);
        n
    }

    /// `exif_process_unicode`: XP fields are decoded with the configured
    /// `exif.encode_unicode` / `exif.decode_unicode_*`.
    fn process_unicode(&self, value: &[u8], byte_count: usize) -> Vec<u8> {
        let decode = if self.motorola_intel != 0 {
            &self.decode_unicode_be
        } else {
            &self.decode_unicode_le
        };
        match convert_bytes(&self.encode_unicode, decode, &value[..byte_count]) {
            Some(v) => v,
            None => {
                // exif_process_string_raw: the raw bytes plus a NUL, and the
                // caller then uses strlen() of the result
                let mut v = value[..byte_count].to_vec();
                v.push(0);
                v
            }
        }
        .into_iter()
        .take_while(|&c| c != 0)
        .collect()
    }

    /// `exif_process_IFD_in_MAKERNOTE`.
    fn process_ifd_in_makernote(
        &mut self,
        vm: &mut Vm,
        buf: &[u8],
        value_off: usize,
        value_len: usize,
        oi: &OffsetInfo,
        displacement: usize,
    ) -> bool {
        let mut chosen: Option<&'static MakerNote> = None;
        let value_ptr = &buf[value_off..value_off + value_len];
        for m in MAKER_NOTE_ARRAY.iter() {
            if let Some(make) = m.make {
                // strcmp: the stored Make includes its NUL, the table entry not
                match &self.make {
                    Some(ours) if cstr(ours) == make => {}
                    _ => continue,
                }
            }
            if let Some(id) = m.id_string {
                // strncmp stops at the first NUL of the C literal, so only the
                // bytes before it are actually compared
                let n = cstr(id).len();
                if value_len >= m.id_string_len && value_ptr.len() >= n && value_ptr[..n] != id[..n]
                {
                    continue;
                }
            }
            chosen = Some(m);
            break;
        }
        let Some(maker_note) = chosen else {
            return true;
        };

        if value_len < 2 || maker_note.offset as usize >= value_len - 1 {
            self.err(
                vm,
                E::WARNING,
                &format!(
                    "IFD data too short: 0x{value_len:04X} offset 0x{:04X}",
                    maker_note.offset
                ),
            );
            return true;
        }
        let Some(tag_table) = maker_note.tag_table else {
            // REQUIRES_CUSTOM_PARSING (DJI info tag): not implemented
            return true;
        };

        let dir_start = maker_note.offset as usize;
        self.sections_found |= FOUND_MAKERNOTE;
        let old_motorola = self.motorola_intel;
        match maker_note.byte_order {
            MN_ORDER_INTEL => self.motorola_intel = 0,
            MN_ORDER_MOTOROLA => self.motorola_intel = 1,
            _ => {}
        }
        let mut num_dir_entries = get16u(&value_ptr[dir_start..], self.motorola_intel);
        if 2 + num_dir_entries as usize * 12 > value_len {
            self.err(
                vm,
                E::NOTICE,
                "Potentially invalid endianness, trying again with different endianness before imminent failure.",
            );
            self.motorola_intel = if self.motorola_intel == 0 { 1 } else { 0 };
            num_dir_entries = get16u(&value_ptr[dir_start..], self.motorola_intel);
        }
        if 2 + num_dir_entries as usize * 12 > value_len {
            self.err(
                vm,
                E::WARNING,
                &format!(
                    "Illegal IFD size: 2 + 0x{num_dir_entries:04X}*12 = 0x{:04X} > 0x{value_len:04X}",
                    2 + num_dir_entries as usize * 12
                ),
            );
            return false;
        }
        if dir_start > value_len - (2 + num_dir_entries as usize * 12) {
            self.err(
                vm,
                E::WARNING,
                &format!(
                    "Illegal IFD size: 0x{:04X} > 0x{value_len:04X}",
                    dir_start + 2 + num_dir_entries as usize * 12
                ),
            );
            return false;
        }

        // MN_OFFSET_MAKER: offsets are relative to the MakerNote value itself.
        let oi = if maker_note.offset_mode == MN_OFFSET_MAKER {
            OffsetInfo::new(value_off, value_off, value_len)
        } else {
            *oi
        };

        for de in 0..num_dir_entries as usize {
            let start = value_off + dir_start + 2 + 12 * de;
            if !self.process_ifd_tag(
                vm,
                buf,
                start,
                &oi,
                displacement,
                SECTION_MAKERNOTE,
                0,
                tag_table,
            ) {
                return false;
            }
        }
        self.motorola_intel = old_motorola;
        true
    }
}

/// `zend_multibyte_encoding_converter` as EXIF uses it: a bad encoding name or
/// unconvertible input drops back to the raw bytes.
fn convert_bytes(to: &[u8], from: &[u8], input: &[u8]) -> Option<Vec<u8>> {
    let to = lookup_enc(to)?;
    let from = lookup_enc(from)?;
    Some(super::mbstring::convert_script(from, to, input))
}

fn lookup_enc(name: &[u8]) -> Option<super::mbstring::Enc> {
    if name.is_empty() {
        return None;
    }
    super::mbstring::lookup(name)
}

// =====================================================================================
// HEIF / ISOBMFF
// =====================================================================================

fn fourcc(id: &[u8]) -> u32 {
    ((id[0] as u32) << 24) | ((id[1] as u32) << 16) | ((id[2] as u32) << 8) | id[3] as u32
}

/// Returns (size, type, header_size).
fn isobmff_parse_box(buf: &[u8]) -> (u64, u32, usize) {
    let size = get32u(buf, 1) as u64;
    let typ = get32u(&buf[4..], 1);
    if size != 1 {
        return (size, typ, 8);
    }
    (get64u(&buf[8..], 1), typ, 16)
}

/// `exif_isobmff_parse_meta`. Returns (offset, size) of the Exif item.
fn isobmff_parse_meta(data: &[u8]) -> (u32, u32) {
    let mut pos_offset = 0u32;
    let mut pos_size = 0u32;
    let end = data.len();
    let mut exif_id: i32 = -1;
    let mut box_offset = 4usize;
    while box_offset + 16 < end {
        let (box_size, box_type, header_size) = isobmff_parse_box(&data[box_offset..]);
        if box_size < header_size as u64 {
            return (pos_offset, pos_size);
        }
        // p/remain model the C macros; CHECK/ADVANCE return from the walk
        let mut p = box_offset;
        let mut remain = end - p;
        if box_type == fourcc(b"iinf") {
            let adv = header_size + 4;
            if remain < adv {
                break;
            }
            remain -= adv;
            p += adv;
            let version = data[p - 4] as i32;
            let item_count: i64 = if version < 2 {
                if remain < 2 {
                    break;
                }
                let n = get16u(&data[p..], 1) as i64;
                p += 2;
                remain -= 2;
                n
            } else {
                if remain < 4 {
                    break;
                }
                let n = get32u(&data[p..], 1) as i64;
                p += 4;
                remain -= 4;
                n
            };
            let mut i = 0i64;
            while i < item_count && p + 20 < end {
                let (item_size, _, item_header) = isobmff_parse_box(&data[p..]);
                if item_size < item_header as u64 {
                    return (pos_offset, pos_size);
                }
                if remain < item_header + 12 {
                    return (pos_offset, pos_size);
                }
                if p + item_header + 8 + 4 <= end
                    && &data[p + item_header + 8..p + item_header + 12] == b"Exif"
                {
                    exif_id = get16u(&data[p + item_header + 4..], 1) as i32;
                    break;
                }
                let adv = item_size as usize;
                if remain < adv {
                    break;
                }
                remain -= adv;
                p += adv;
                i += 1;
            }
            if exif_id < 0 {
                break;
            }
        } else if box_type == fourcc(b"iloc") {
            let adv = header_size + 6;
            if remain < adv {
                break;
            }
            remain -= adv;
            p += adv;
            let version = data[p - 6] as i32;
            let item_count: i64 = if version < 2 {
                if remain < 2 {
                    break;
                }
                let n = get16u(&data[p..], 1) as i64;
                p += 2;
                n
            } else {
                if remain < 4 {
                    break;
                }
                let n = get32u(&data[p..], 1) as i64;
                p += 4;
                n
            };
            let mut i = 0i64;
            while i < item_count && p + 16 < end {
                if get16u(&data[p..], 1) as i32 == exif_id {
                    pos_offset = get32u(&data[p + 8..], 1);
                    pos_size = get32u(&data[p + 12..], 1);
                    break;
                }
                p += 16;
                i += 1;
            }
            break;
        }
        if (end as i64 - 16 - box_offset as i64) <= box_size as i64 {
            break;
        }
        box_offset += box_size as usize;
    }
    (pos_offset, pos_size)
}

impl ImageInfo<'_> {
    /// `exif_scan_HEIF_header`.
    fn scan_heif_header(&mut self, vm: &mut Vm, buf: &mut [u8]) -> bool {
        let file_size = self.file_size;
        let mut offset = get32u(buf, 1) as u64;
        while file_size.saturating_sub(16) > offset {
            if !self.out().seek(offset as i64, 0, vm) {
                break;
            }
            let head = {
                let s = self.infile.as_mut().unwrap();
                read_looped(s, 16, vm)
            };
            if head.len() != 16 {
                break;
            }
            buf[..16].copy_from_slice(&head);
            let (box_size, box_type, box_header_size) = isobmff_parse_box(buf);
            if box_size < box_header_size as u64 {
                break;
            }
            if box_type == fourcc(b"meta") {
                let limit = box_size - box_header_size as u64;
                if limit < 36 || limit > file_size {
                    break;
                }
                let mut data = vec![0u8; limit as usize];
                let remain = 16 - box_header_size;
                if remain > 0 {
                    data[..remain].copy_from_slice(&buf[box_header_size..16]);
                }
                let mut pos = (0u32, 0u32);
                let got = {
                    let n = (limit as usize) - remain;
                    let s = self.infile.as_mut().unwrap();
                    read_looped(s, n, vm)
                };
                if got.len() as u64 == limit - remain as u64 {
                    data[remain..].copy_from_slice(&got);
                    pos = isobmff_parse_meta(&data);
                }
                if pos.1 >= 2
                    && (pos.1 as u64) < file_size
                    && file_size - pos.1 as u64 >= pos.0 as u64
                    && self.out().seek(pos.0 as i64 + 2, 0, vm)
                {
                    let limit = (pos.1 - 2) as usize;
                    let got = {
                        let s = self.infile.as_mut().unwrap();
                        read_looped(s, limit, vm)
                    };
                    if got.len() == limit {
                        self.process_app1(vm, &got, limit, pos.0 as usize + 2);
                        return true;
                    }
                }
                break;
            }
            // the C loop wraps size_t; an overflowing addition breaks out
            if offset.wrapping_add(box_size) < offset {
                break;
            }
            offset += box_size;
        }
        false
    }
}

// =====================================================================================
// exif_scan_FILE_header and file/stream loading
// =====================================================================================

impl ImageInfo<'_> {
    fn scan_file_header(&mut self, vm: &mut Vm) -> bool {
        let mut file_header = [0u8; 16];
        self.file_type = IMAGE_FILETYPE_UNKNOWN;
        if self.file_size < 2 {
            let n = self.file_size;
            self.err(vm, E::WARNING, &format!("File too small ({n})"));
            return false;
        }
        self.out().seek(0, 0, vm);
        let h = {
            let s = self.infile.as_mut().unwrap();
            read_looped(s, 2, vm)
        };
        if h.len() != 2 {
            return false;
        }
        file_header[..2].copy_from_slice(&h);
        if file_header[0] == 0xff && file_header[1] == 0xD8 {
            self.file_type = IMAGE_FILETYPE_JPEG;
            if self.scan_jpeg_header(vm) {
                return true;
            }
            self.err(vm, E::WARNING, "Invalid JPEG file");
            return false;
        } else if self.file_size >= 8 {
            let h = {
                let s = self.infile.as_mut().unwrap();
                read_looped(s, 6, vm)
            };
            if h.len() != 6 {
                return false;
            }
            file_header[2..8].copy_from_slice(&h);
            if &file_header[..4] == b"II\x2A\x00" {
                self.file_type = IMAGE_FILETYPE_TIFF_II;
                self.motorola_intel = 0;
                self.sections_found |= FOUND_IFD0;
                let off = get32u(&file_header[4..], self.motorola_intel) as u64;
                if self.process_ifd_in_tiff(vm, off, SECTION_IFD0) {
                    return true;
                }
                self.err(vm, E::WARNING, "Invalid TIFF file");
                return false;
            } else if &file_header[..4] == b"MM\x00\x2a" {
                self.file_type = IMAGE_FILETYPE_TIFF_MM;
                self.motorola_intel = 1;
                self.sections_found |= FOUND_IFD0;
                let off = get32u(&file_header[4..], self.motorola_intel) as u64;
                if self.process_ifd_in_tiff(vm, off, SECTION_IFD0) {
                    return true;
                }
                self.err(vm, E::WARNING, "Invalid TIFF file");
                return false;
            } else if self.file_size > 16
                && &file_header[4..8] == b"ftyp"
                && {
                    let h = {
                        let s = self.infile.as_mut().unwrap();
                        read_looped(s, 4, vm)
                    };
                    if h.len() == 4 {
                        file_header[8..12].copy_from_slice(&h);
                        true
                    } else {
                        false
                    }
                }
                && (&file_header[8..12] == b"heic"
                    || &file_header[8..12] == b"heix"
                    || &file_header[8..12] == b"mif1")
            {
                let mut buf = file_header.to_vec();
                if self.scan_heif_header(vm, &mut buf) {
                    self.file_type = IMAGE_FILETYPE_HEIF;
                    return true;
                }
                self.err(vm, E::WARNING, "Invalid HEIF file");
                return false;
            } else {
                self.err(vm, E::WARNING, "File not supported");
                return false;
            }
        }
        false
    }
}

fn image_type_to_mime_type(t: i32) -> &'static str {
    match t {
        1 => "image/gif",
        2 => "image/jpeg",
        3 => "image/png",
        4 | 13 => "application/x-shockwave-flash",
        5 => "image/psd",
        6 => "image/bmp",
        7 | 8 => "image/tiff",
        14 => "image/iff",
        15 => "image/vnd.wap.wbmp",
        9 => "application/octet-stream",
        10 => "image/jp2",
        16 => "image/xbm",
        17 => "image/vnd.microsoft.icon",
        18 => "image/webp",
        19 => "image/avif",
        20 => "image/heif",
        IMAGE_FILETYPE_SVG => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

// =====================================================================================
// The public functions
// =====================================================================================

/// `exif_read_data`'s and `exif_thumbnail`'s opening of a path: `STREAM_MUST_SEEK
/// | IGNORE_PATH` and *no* REPORT_ERRORS, so a failed open prints only Zend's
/// "Unable to open file".
fn open_exif_path(vm: &mut Vm, path: &[u8], fname: &str) -> Option<Stream> {
    if path.is_empty() {
        vm.value_error("Path must not be empty");
        return None;
    }
    // without REPORT_ERRORS the wrapper's own error stays unsaid; the
    // "Unable to find the wrapper" line is logged during the lookup
    let o =
        super::streams::open_wrapper_ex(vm, path, b"rb", true, false, fname, &None, false, false)?;
    let s = o.into_stream(vm, path, true, false, fname);
    // the id an internal open spends and then drops
    crate::resource::burn_resource_id(vm);
    Some(s)
}

impl<'a> ImageInfo<'a> {
    /// `exif_read_from_stream`: rewind, parse, and put the caller's position
    /// back afterwards.
    fn read_from_stream(&mut self, vm: &mut Vm, mut stream: Src<'a>) -> bool {
        let old_pos = stream.tell().unwrap_or(0);
        if old_pos != 0 {
            stream.seek(0, 0, vm);
        }
        let r = self.read_from_impl(vm, stream);
        if old_pos != 0
            && let Some(s) = self.infile.as_mut()
        {
            s.seek(old_pos as i64, 0, vm);
        }
        r
    }

    fn read_from_impl(&mut self, vm: &mut Vm, stream: Src<'a>) -> bool {
        self.infile = Some(stream);
        if !self.set_file_identity(vm) {
            return false;
        }
        self.encode_unicode = ini(vm, b"exif.encode_unicode", b"ISO-8859-15");
        self.decode_unicode_be = ini(vm, b"exif.decode_unicode_motorola", b"UCS-2BE");
        self.decode_unicode_le = ini(vm, b"exif.decode_unicode_intel", b"UCS-2LE");
        self.encode_jis = ini(vm, b"exif.encode_jis", b"");
        self.decode_jis_be = ini(vm, b"exif.decode_jis_motorola", b"JIS");
        self.decode_jis_le = ini(vm, b"exif.decode_jis_intel", b"JIS");
        self.ifd_nesting_level = 0;
        self.ifd_count = 0;
        self.num_errors = 0;
        self.scan_file_header(vm)
    }

    /// The FileName/FileDateTime/FileSize part of `exif_read_from_impl`.
    fn set_file_identity(&mut self, vm: &mut Vm) -> bool {
        let is_stdio = matches!(
            self.infile.as_ref().map(|s| &s.data),
            Some(StreamData::File(_))
        );
        if is_stdio {
            let path = self.infile.as_ref().unwrap().path.to_vec();
            if !path.is_empty() {
                let path = super::fs::unknown_wrapper_path(vm, &path);
                if let Some(st) = super::fs::do_stat(vm, &path, 0) {
                    if (st.mode & libc::S_IFMT as i64) != libc::S_IFREG as i64 {
                        self.err(vm, E::WARNING, "Not a file");
                        self.infile = None;
                        return false;
                    }
                    let base = super::fs::php_basename(&path, b"");
                    self.file_name = Some(base.to_vec());
                    self.file_date_time = st.mtime;
                    self.file_size = st.size as u64;
                }
            }
        } else if self.file_size == 0 {
            let s = self.infile.as_mut().unwrap();
            s.seek(0, 2, vm);
            self.file_size = s.tell().unwrap_or(0);
            s.seek(0, 0, vm);
        }
        true
    }
}

fn ini(vm: &Vm, name: &[u8], default: &[u8]) -> Vec<u8> {
    match vm.ini.get(name) {
        Some(v) => v.as_bytes().to_vec(),
        None => default.to_vec(),
    }
}

fn exif_read_data(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let file = arg(args, 0);
    let sections_needed = match args.get(1).as_deref() {
        None | Some(Zval::Null) => None,
        Some(v) => {
            let s = match vm.to_zstr(&v.deref()) {
                Some(s) => s,
                None => return Zval::Bool(false),
            };
            Some(s.to_vec())
        }
    };
    let sub_arrays = truthy(&arg(args, 2));
    let read_thumbnail = truthy(&arg(args, 3));

    let mut sections: i32 = 0;
    if let Some(needed) = &sections_needed {
        let mut s = Vec::with_capacity(needed.len() + 2);
        s.push(b',');
        s.extend_from_slice(needed);
        s.push(b',');
        for b in s.iter_mut().skip(1) {
            if *b == b' ' {
                *b = b',';
            }
        }
        for i in 0..SECTION_COUNT {
            let pat = format!(",{},", section_name(i));
            if find(&s, pat.as_bytes()) {
                sections |= 1 << i;
            }
        }
    }

    let mut info = ImageInfo::new();
    info.read_thumbnail = read_thumbnail;
    let ret = if let Zval::Resource(r) = &file {
        let Some(stream) = crate::resource::stream_of_resource(vm, r) else {
            let fname = vm.current_function_name();
            vm.throw_error(
                "TypeError",
                format!("{fname}(): supplied resource is not a valid stream resource"),
            );
            return Zval::Bool(false);
        };
        info.read_from_stream(vm, Src::Borrowed(stream))
    } else {
        let v = file.deref();
        let Some(path) = vm.to_zstr(&v) else {
            return Zval::Bool(false);
        };
        if path.is_empty() {
            vm.arg_value_error(1, "must not be empty");
            return Zval::Bool(false);
        }
        if path.as_bytes().contains(&0) {
            vm.arg_value_error(1, "must not contain any null bytes");
            return Zval::Bool(false);
        }
        let bytes = path.to_vec();
        match open_exif_path(vm, &bytes, "exif_read_data") {
            Some(s) => info.read_from_impl(vm, Src::Owned(s)),
            None => {
                if vm.exception.is_some() {
                    return Zval::Bool(false);
                }
                info.err(vm, E::WARNING, "Unable to open file");
                false
            }
        }
    };

    let sections_str = section_list(info.sections_found);
    info.sections_found |= FOUND_COMPUTED | FOUND_FILE;
    if !ret || (sections != 0 && (sections & info.sections_found) == 0) {
        return Zval::Bool(false);
    }

    info.add_str(SECTION_FILE, "FileName", info.file_name.clone().as_deref());
    info.add_int(SECTION_FILE, "FileDateTime", info.file_date_time);
    let file_size = info.file_size;
    info.add_int(SECTION_FILE, "FileSize", file_size as i64);
    let file_type = info.file_type;
    info.add_int(SECTION_FILE, "FileType", file_type as i64);
    info.add_str(
        SECTION_FILE,
        "MimeType",
        Some(image_type_to_mime_type(file_type).as_bytes()),
    );
    // exif_get_sectionlist never returns NULL, so the empty list stays ""
    info.add_str(SECTION_FILE, "SectionsFound", Some(sections_str.as_bytes()));

    let (width, height) = (info.width, info.height);
    if width > 0 && height > 0 {
        info.add_fmt(
            vm,
            SECTION_COMPUTED,
            "html",
            "width=\"%d\" height=\"%d\"",
            &CallArgs::from([Zval::Long(width as i64), Zval::Long(height as i64)]),
        );
        info.add_int(SECTION_COMPUTED, "Height", height as i64);
        info.add_int(SECTION_COMPUTED, "Width", width as i64);
    }
    let is_color = info.is_color;
    info.add_int(SECTION_COMPUTED, "IsColor", is_color as i64);
    let motorola = info.motorola_intel;
    if motorola != -1 {
        info.add_int(SECTION_COMPUTED, "ByteOrderMotorola", motorola as i64);
    }
    if info.focal_length != 0.0 {
        let fl = info.focal_length;
        info.add_fmt(
            vm,
            SECTION_COMPUTED,
            "FocalLength",
            "%4.1Fmm",
            &CallArgs::from([Zval::Double(fl as f64)]),
        );
        if info.ccd_width != 0.0 {
            let v = (fl / info.ccd_width * 35.0 + 0.5) as i32;
            info.add_fmt(
                vm,
                SECTION_COMPUTED,
                "35mmFocalLength",
                "%dmm",
                &CallArgs::from([Zval::Long(v as i64)]),
            );
        }
    }
    if info.ccd_width != 0.0 {
        let v = info.ccd_width as i32;
        info.add_fmt(
            vm,
            SECTION_COMPUTED,
            "CCDWidth",
            "%dmm",
            &CallArgs::from([Zval::Long(v as i64)]),
        );
    }
    if info.exposure_time > 0.0 {
        let et = info.exposure_time;
        let recip = 0.5 + 1.0 / et;
        if et <= 0.5 && recip < i32::MAX as f32 {
            info.add_fmt(
                vm,
                SECTION_COMPUTED,
                "ExposureTime",
                "%0.3F s (1/%d)",
                &CallArgs::from([Zval::Double(et as f64), Zval::Long(recip as i64)]),
            );
        } else {
            info.add_fmt(
                vm,
                SECTION_COMPUTED,
                "ExposureTime",
                "%0.3F s",
                &CallArgs::from([Zval::Double(et as f64)]),
            );
        }
    }
    if info.aperture_f_number != 0.0 {
        let a = info.aperture_f_number;
        info.add_fmt(
            vm,
            SECTION_COMPUTED,
            "ApertureFNumber",
            "f/%.1F",
            &CallArgs::from([Zval::Double(a as f64)]),
        );
    }
    if info.distance != 0.0 {
        if info.distance < 0.0 {
            info.add_str(SECTION_COMPUTED, "FocusDistance", Some(b"Infinite"));
        } else {
            let d = info.distance;
            info.add_fmt(
                vm,
                SECTION_COMPUTED,
                "FocusDistance",
                "%0.2Fm",
                &CallArgs::from([Zval::Double(d as f64)]),
            );
        }
    }
    if let Some(uc) = info.user_comment.clone() {
        let n = info.user_comment_length;
        info.add_buffer(SECTION_COMPUTED, "UserComment", n, &uc);
        if let Some(e) = info.user_comment_encoding.clone()
            && !cstr(&e).is_empty()
        {
            info.add_str(SECTION_COMPUTED, "UserCommentEncoding", Some(&e));
        }
    }
    let c = info.copyright.clone();
    info.add_str(SECTION_COMPUTED, "Copyright", c.as_deref());
    let c = info.copyright_photographer.clone();
    info.add_str(SECTION_COMPUTED, "Copyright.Photographer", c.as_deref());
    let c = info.copyright_editor.clone();
    info.add_str(SECTION_COMPUTED, "Copyright.Editor", c.as_deref());

    for (tag, value) in info.xp_fields.clone() {
        let name = tagname_debug(tag as u32, TAG_TABLE_IFD).to_string();
        info.add_str(SECTION_WINXP, &name, Some(&value));
    }
    if info.thumbnail.size != 0 {
        if read_thumbnail {
            // a NULL data pointer makes the value NULL in the output array
            let data = info.thumbnail.data.clone();
            info.add_tag(
                vm,
                SECTION_THUMBNAIL,
                "THUMBNAIL",
                0xFFFF,
                TAG_FMT_UNDEFINED,
                info.thumbnail.size as usize,
                data.as_deref(),
                info.thumbnail.size as usize,
            );
        }
        if info.thumbnail.width == 0 || info.thumbnail.height == 0 {
            info.scan_thumbnail(vm);
        }
        let ft = info.thumbnail.filetype;
        info.add_int(SECTION_COMPUTED, "Thumbnail.FileType", ft as i64);
        info.add_str(
            SECTION_COMPUTED,
            "Thumbnail.MimeType",
            Some(image_type_to_mime_type(ft).as_bytes()),
        );
    }
    if info.thumbnail.width != 0 && info.thumbnail.height != 0 {
        let (h, w) = (info.thumbnail.height, info.thumbnail.width);
        info.add_int(SECTION_COMPUTED, "Thumbnail.Height", h as i64);
        info.add_int(SECTION_COMPUTED, "Thumbnail.Width", w as i64);
    }

    let mut out = ZArray::new();
    info.add_assoc(&mut out, sub_arrays, SECTION_FILE);
    info.add_assoc(&mut out, true, SECTION_COMPUTED);
    info.add_assoc(&mut out, sub_arrays, SECTION_ANY_TAG);
    info.add_assoc(&mut out, sub_arrays, SECTION_IFD0);
    info.add_assoc(&mut out, true, SECTION_THUMBNAIL);
    info.add_assoc(&mut out, true, SECTION_COMMENT);
    info.add_assoc(&mut out, sub_arrays, SECTION_EXIF);
    info.add_assoc(&mut out, sub_arrays, SECTION_GPS);
    info.add_assoc(&mut out, sub_arrays, SECTION_INTEROP);
    info.add_assoc(&mut out, sub_arrays, SECTION_FPIX);
    info.add_assoc(&mut out, sub_arrays, SECTION_APP12);
    info.add_assoc(&mut out, sub_arrays, SECTION_WINXP);
    info.add_assoc(&mut out, sub_arrays, SECTION_MAKERNOTE);
    Zval::arr(out)
}

fn find(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn truthy(v: &Zval) -> bool {
    match v {
        Zval::Bool(b) => *b,
        Zval::Long(l) => *l != 0,
        Zval::Double(d) => *d != 0.0,
        Zval::Str(s) => !s.as_bytes().is_empty() && s.as_bytes() != b"0",
        Zval::Arr(a) => !a.is_empty(),
        Zval::Null | Zval::Undef => false,
        Zval::Ref(r) => truthy(&r.borrow()),
        _ => true,
    }
}

fn exif_thumbnail(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let file = arg(args, 0);
    let mut info = ImageInfo::new();
    info.read_thumbnail = true;
    let ret = if let Zval::Resource(r) = &file {
        let Some(stream) = crate::resource::stream_of_resource(vm, r) else {
            let fname = vm.current_function_name();
            vm.throw_error(
                "TypeError",
                format!("{fname}(): supplied resource is not a valid stream resource"),
            );
            return Zval::Bool(false);
        };
        info.read_from_stream(vm, Src::Borrowed(stream))
    } else {
        let v = file.deref();
        let Some(path) = vm.to_zstr(&v) else {
            return Zval::Bool(false);
        };
        if path.is_empty() {
            vm.arg_value_error(1, "must not be empty");
            return Zval::Bool(false);
        }
        if path.as_bytes().contains(&0) {
            vm.arg_value_error(1, "must not contain any null bytes");
            return Zval::Bool(false);
        }
        let bytes = path.to_vec();
        match open_exif_path(vm, &bytes, "exif_thumbnail") {
            Some(s) => info.read_from_stream(vm, Src::Owned(s)),
            None => {
                if vm.exception.is_some() {
                    return Zval::Bool(false);
                }
                info.err(vm, E::WARNING, "Unable to open file");
                false
            }
        }
    };

    if !ret {
        return Zval::Bool(false);
    }
    let Some(data) = info
        .thumbnail
        .data
        .clone()
        .filter(|_| info.thumbnail.size != 0)
    else {
        return Zval::Bool(false);
    };
    if args.len() > 1
        && (info.thumbnail.width == 0 || info.thumbnail.height == 0)
        && !info.scan_thumbnail(vm)
    {
        info.thumbnail.width = 0;
        info.thumbnail.height = 0;
    }
    let w = info.thumbnail.width;
    let h = info.thumbnail.height;
    let ft = info.thumbnail.filetype;
    if let Some(v) = args.get(1) {
        set_ref(&v, Zval::Long(w as i64));
    }
    if let Some(v) = args.get(2) {
        set_ref(&v, Zval::Long(h as i64));
    }
    if let Some(v) = args.get(3) {
        set_ref(&v, Zval::Long(ft as i64));
    }
    Zval::Str(ZStr::new(data))
}

/// `ZEND_TRY_ASSIGN_REF_LONG`: a reference is written, anything else ignored.
fn set_ref(v: &Zval, val: Zval) {
    if let Zval::Ref(r) = v {
        r.set(val);
    }
}

fn exif_tagname(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // argument preparation already coerced the declared `int`
    let tag = match arg(args, 0) {
        Zval::Long(l) => l,
        _ => return Zval::Bool(false),
    };
    if !(0..=0xFFFF).contains(&tag) {
        return Zval::Bool(false);
    }
    match tagname(tag as u32, TAG_TABLE_IFD) {
        Some(n) => Zval::from(n),
        None => Zval::Bool(false),
    }
}

fn exif_imagetype(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(path) = vm.to_zstr(&v) else {
        return Zval::Bool(false);
    };
    if path.as_bytes().contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Bool(false);
    }
    let bytes = path.to_vec();
    if bytes.is_empty() {
        vm.value_error("Path must not be empty");
        return Zval::Bool(false);
    }
    let Some(mut s) = super::streams::open_read(vm, &bytes, "exif_imagetype", &None) else {
        return Zval::Bool(false);
    };
    let head = s.read_exact_up_to(12, vm).unwrap_or_default();
    let itype = get_image_type(&mut s, &head, &bytes, vm);
    if itype == IMAGE_FILETYPE_UNKNOWN {
        Zval::Bool(false)
    } else {
        Zval::Long(itype as i64)
    }
}

fn be32(v: &[u8]) -> u32 {
    u32::from_be_bytes([v[0], v[1], v[2], v[3]])
}

/// `php_error_docref`: the running function's name prefixes the message.
fn warn_docref(vm: &mut Vm, msg: &str) {
    let fname = vm.current_function_name();
    vm.warn(format!("{fname}(): {msg}"));
}

/// `php_handle_jpc` (image.c:583): a raw JPEG 2000 codestream. `pos` is where
/// the caller's signature scan left the stream — the SOC marker plus one byte.
fn handle_jpc(vm: &mut Vm, bytes: &[u8], mut pos: usize) -> Option<GfxInfo> {
    const JPEG2000_MARKER_SIZ: u8 = 0x51;
    if *bytes.get(pos)? != JPEG2000_MARKER_SIZ {
        warn_docref(
            vm,
            "JPEG2000 codestream corrupt(Expected SIZ marker not found after SOC)",
        );
        return None;
    }
    pos += 1;
    // Lsiz, Rsiz, then Xsiz and Ysiz
    let dims = bytes.get(pos..pos + 12)?;
    pos += 12;
    let width = be32(&dims[4..8]);
    let height = be32(&dims[8..12]);
    pos += 24;
    let c = bytes.get(pos..pos + 2)?;
    pos += 2;
    let channels = (u32::from(c[0]) << 8) + u32::from(c[1]);
    if channels > 256 {
        return None;
    }
    let mut bits = 0;
    for _ in 0..channels {
        let ssiz = *bytes.get(pos)?;
        pos += 3; // Ssiz[i], XRsiz[i], YRsiz[i]
        bits = bits.max(u32::from(ssiz) + 1);
    }
    Some(GfxInfo {
        width,
        height,
        bits,
        channels,
    })
}

/// `php_handle_jp2` (image.c:654): the box wrapper around a codestream.
fn handle_jp2(vm: &mut Vm, bytes: &[u8], mut pos: usize) -> Option<GfxInfo> {
    let mut result = None;
    while let Some(h) = bytes.get(pos..pos + 8) {
        let box_length = be32(&h[0..4]);
        let box_type = &h[4..8];
        pos += 8;
        if box_length == 1 {
            return None;
        }
        if box_type == b"jp2c" {
            // skip the first 3 bytes, as php_getimagetype's scan would have
            pos += 3;
            result = handle_jpc(vm, bytes, pos);
            break;
        }
        if (box_length as i32) <= 0 {
            break;
        }
        pos += box_length as usize - 8;
    }
    if result.is_none() {
        warn_docref(vm, "JP2 file has no codestreams at root level");
    }
    result
}

// =====================================================================================
// getimagesize / image_type_to_* (ext/standard/image.c)
// =====================================================================================

struct GfxInfo {
    width: u32,
    height: u32,
    bits: u32,
    channels: u32,
}

fn svg_dimensions(bytes: &[u8]) -> Option<((u32, String), (u32, String))> {
    use xmloxide::parser::ParseOptions;
    use xmloxide::reader::{XmlNodeType, XmlReader};

    if bytes.first() != Some(&b'<') {
        return None;
    }
    let bytes = &bytes[..bytes.len().min(MAX_SVG_PROBE_BYTES)];
    let text = super::xml_decode::decode_xml_source(bytes, None, false)?;
    let has_dtd = text.contains("<!DOCTYPE") || text.contains("<!doctype");
    // DTD validation walks entity dependencies recursively before the reader's
    // expansion counter takes effect. Bound the potential recursion separately.
    if has_dtd
        && text
            .bytes()
            .filter(|&byte| matches!(byte, b'&' | b'%'))
            .take(129)
            .count()
            > 128
    {
        return None;
    }
    let max_expansions = (MAX_SVG_PROBE_BYTES / text.len().max(1)).max(1) as u32;
    let options = ParseOptions::default();
    let max_expansions = options.max_entity_expansions.min(max_expansions);
    let options = options.max_entity_expansions(max_expansions);
    let mut reader = XmlReader::with_options(&text, options.clone());
    while reader.read().ok()? {
        if reader.node_type() != XmlNodeType::Element {
            continue;
        }
        if !reader.local_name()?.eq_ignore_ascii_case("svg")
            || reader.prefix().is_some() && reader.namespace_uri().is_none()
        {
            return None;
        }
        if reader.attribute_count() > options.max_attributes as usize {
            return None;
        }
        let dimensions = reader
            .get_attribute("width")
            .zip(reader.get_attribute("height"))
            .map(|(width, height)| Some((svg_dimension(width)?, svg_dimension(height)?)));
        let mut attributes = std::collections::HashSet::new();
        if reader.move_to_first_attribute() {
            loop {
                let namespace = reader.namespace_uri().or_else(|| reader.prefix());
                if !attributes.insert((
                    namespace.map(str::to_owned),
                    reader.local_name()?.to_owned(),
                )) {
                    return None;
                }
                if !reader.move_to_next_attribute() {
                    break;
                }
            }
            reader.move_to_element();
        }
        // The reference reader checks the data it has already buffered, but
        // can expose the root before EOF even if its closing tag is missing.
        if bytes.len() <= 512 {
            loop {
                match reader.read() {
                    Ok(true) => continue,
                    Ok(false) => break,
                    Err(error)
                        if error.location.byte_offset == text.len()
                            && !error.message.starts_with("mismatched end tag") =>
                    {
                        break;
                    }
                    Err(_) => return None,
                }
            }
        }
        return match dimensions {
            Some(dimensions) => dimensions,
            None if has_dtd => {
                let document = xmloxide::parser::parse_str_with_options(&text, &options).ok()?;
                let root = document.root_element()?;
                let attribute = |name| {
                    document
                        .attributes(root)
                        .iter()
                        .find(|attr| attr.prefix.is_none() && attr.name == name)
                        .map(|attr| attr.value.as_str())
                };
                Some((
                    svg_dimension(attribute("width")?)?,
                    svg_dimension(attribute("height")?)?,
                ))
            }
            None => None,
        };
    }
    None
}

fn svg_dimension(value: &str) -> Option<(u32, String)> {
    let end = value.bytes().take_while(u8::is_ascii_digit).count();
    let (digits, unit) = value.split_at(end);
    if digits.is_empty() || !unit.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return None;
    }
    // PHP parses a signed zend_long and stores the result in an unsigned int.
    let dimension = digits.parse::<i64>().unwrap_or(i64::MAX) as u32;
    let unit = if unit.is_empty() { "px" } else { unit };
    Some((dimension, unit.to_owned()))
}

fn image_type_to_mime_type_fn(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let t = crate::vm::ops::to_long(&arg(args, 0)) as i32;
    Zval::from(image_type_to_mime_type(t))
}

fn image_type_to_extension(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let t = crate::vm::ops::to_long(&arg(args, 0));
    let inc_dot = if args.len() > 1 {
        crate::vm::ops::truthy(&arg(args, 1))
    } else {
        true
    };
    let ext = match t {
        1 => ".gif",
        2 => ".jpeg",
        3 => ".png",
        4 | 13 => ".swf",
        5 => ".psd",
        6 | 15 => ".bmp",
        7 | 8 => ".tiff",
        14 => ".iff",
        9 => ".jpc",
        10 => ".jp2",
        11 => ".jpx",
        12 => ".jb2",
        16 => ".xbm",
        17 => ".ico",
        18 => ".webp",
        19 => ".avif",
        20 => ".heif",
        21 => ".svg",
        _ => return Zval::Bool(false),
    };
    Zval::from(if inc_dot { ext } else { &ext[1..] })
}

fn handle_gif(bytes: &[u8]) -> Option<GfxInfo> {
    // php_getimagetype stopped after the 3-byte signature; php_handle_gif
    // skips 3 more bytes and reads w/h/flags
    let dim = bytes.get(6..11)?;
    if dim.len() != 5 {
        return None;
    }
    Some(GfxInfo {
        width: u32::from(dim[0]) | (u32::from(dim[1]) << 8),
        height: u32::from(dim[2]) | (u32::from(dim[3]) << 8),
        bits: if dim[4] & 0x80 != 0 {
            u32::from(dim[4] & 0x07) + 1
        } else {
            0
        },
        channels: 3,
    })
}

fn handle_png(bytes: &[u8]) -> Option<GfxInfo> {
    // 5 more signature bytes (8 total) then 9 bytes of IHDR
    let dim = bytes.get(16..25)?;
    if dim.len() != 9 {
        return None;
    }
    Some(GfxInfo {
        width: be32(&dim[0..4]),
        height: be32(&dim[4..8]),
        bits: u32::from(dim[8]),
        channels: 0,
    })
}

fn handle_psd(bytes: &[u8]) -> Option<GfxInfo> {
    let dim = bytes.get(14..22)?;
    if dim.len() != 8 {
        return None;
    }
    Some(GfxInfo {
        height: (u32::from(dim[0]) << 24)
            + (u32::from(dim[1]) << 16)
            + (u32::from(dim[2]) << 8)
            + u32::from(dim[3]),
        width: (u32::from(dim[4]) << 24)
            + (u32::from(dim[5]) << 16)
            + (u32::from(dim[6]) << 8)
            + u32::from(dim[7]),
        bits: 0,
        channels: 0,
    })
}

fn handle_bmp(bytes: &[u8]) -> Option<GfxInfo> {
    let dim = bytes.get(14..30)?;
    if dim.len() != 16 {
        return None;
    }
    let size = (u32::from(dim[3]) << 24)
        + (u32::from(dim[2]) << 16)
        + (u32::from(dim[1]) << 8)
        + u32::from(dim[0]);
    if size == 12 {
        Some(GfxInfo {
            width: (u32::from(dim[5]) << 8) + u32::from(dim[4]),
            height: (u32::from(dim[7]) << 8) + u32::from(dim[6]),
            bits: u32::from(dim[11]),
            channels: 0,
        })
    } else if size > 12 && (size <= 64 || size == 108 || size == 124) {
        let h = (u32::from(dim[11]) << 24)
            + (u32::from(dim[10]) << 16)
            + (u32::from(dim[9]) << 8)
            + u32::from(dim[8]);
        Some(GfxInfo {
            width: (u32::from(dim[7]) << 24)
                + (u32::from(dim[6]) << 16)
                + (u32::from(dim[5]) << 8)
                + u32::from(dim[4]),
            height: (h as i32).unsigned_abs(),
            bits: (u32::from(dim[15]) << 8) + u32::from(dim[14]),
            channels: 0,
        })
    } else {
        None
    }
}

fn handle_iff(bytes: &[u8]) -> Option<GfxInfo> {
    // php_getimagetype stopped after the 4-byte signature; php_handle_iff
    // reads the form type from there.
    if bytes.len() < 12 {
        return None;
    }
    if &bytes[8..12] != b"ILBM" && &bytes[8..12] != b"PBM " {
        return None;
    }
    let mut i = 12usize;
    loop {
        let a = bytes.get(i..i + 8)?;
        i += 8;
        let chunk_id = be32(&a[0..4]);
        let size = be32(&a[4..8]) as i32;
        if size < 0 {
            return None;
        }
        let mut size = size as usize;
        if size & 1 == 1 {
            if size == i32::MAX as usize {
                return None;
            }
            size += 1;
        }
        if chunk_id == 0x424d_4844 {
            if size < 9 {
                return None;
            }
            let hdr = bytes.get(i..i + 9)?;
            let width = ((u16::from(hdr[0]) << 8) + u16::from(hdr[1])) as i16;
            let height = ((u16::from(hdr[2]) << 8) + u16::from(hdr[3])) as i16;
            let bits = hdr[8];
            if width > 0 && height > 0 && bits > 0 && bits < 33 {
                return Some(GfxInfo {
                    width: u32::from(width as u16),
                    height: u32::from(height as u16),
                    bits: u32::from(bits),
                    channels: 0,
                });
            }
            return None;
        }
        i = i.checked_add(size)?;
    }
}

/// `php_handle_avif` over the in-memory buffer: the `ispe` box gives the
/// dimensions, `pixi`/`av1C` the bit depth and channel count.
fn handle_avif(bytes: &[u8]) -> Option<GfxInfo> {
    let ispe = bytes.windows(4).position(|w| w == b"ispe")?;
    let d = bytes.get(ispe + 8..ispe + 16)?;
    let width = be32(&d[0..4]);
    let height = be32(&d[4..8]);
    if width == 0 || height == 0 {
        return None;
    }
    let mut bits = 0u32;
    let mut channels = 0u32;
    if let Some(p) = bytes.windows(4).position(|w| w == b"pixi")
        && let Some(px) = bytes.get(p + 8..p + 12)
    {
        channels = u32::from(px[0]);
        bits = u32::from(px[1]);
    }
    // an alpha auxiliary plane adds one more channel (avifinfo.c:280)
    const ALPHA: &[u8] = b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha";
    if bytes.windows(ALPHA.len()).any(|w| w == ALPHA) {
        channels += 1;
    }
    Some(GfxInfo {
        width,
        height,
        bits,
        channels,
    })
}

/// `php_swf_get_bits`: `count` bits starting at bit `pos`, MSB first.
fn swf_get_bits(buf: &[u8], pos: usize, count: usize) -> u32 {
    let mut result = 0u32;
    for i in pos..pos + count {
        let bit = (buf[i / 8] >> (7 - (i % 8))) & 1;
        result += (bit as u32) << (count - (i - pos) - 1);
    }
    result
}

/// `php_handle_swf`: the frame size lives in the RECT after the 8-byte header.
fn handle_swf(bytes: &[u8]) -> Option<GfxInfo> {
    // php_getimagetype read 3 bytes, then php_stream_seek(5) lands on 8,
    // where the RECT begins
    let a = bytes.get(8..40)?;
    let bits = swf_get_bits(a, 0, 5) as usize;
    let width = (swf_get_bits(a, 5 + bits, bits) - swf_get_bits(a, 5, bits)) / 20;
    let height = (swf_get_bits(a, 5 + 3 * bits, bits) - swf_get_bits(a, 5 + 2 * bits, bits)) / 20;
    Some(GfxInfo {
        width,
        height,
        bits: 0,
        channels: 0,
    })
}

/// `php_handle_swc`: the body after the 8-byte header is zlib-compressed.
#[cfg(feature = "ext-zlib")]
fn handle_swc(bytes: &[u8]) -> Option<GfxInfo> {
    use flate2::{Decompress, FlushDecompress, Status};

    let compressed = bytes.get(8..)?;
    let mut decoder = Decompress::new(true);
    let mut rect = [0; 64];
    let first = decoder.decompress(compressed.get(..64)?, &mut rect, FlushDecompress::Finish);
    if !matches!(first, Ok(Status::StreamEnd)) {
        // PHP retries with `safe_ferealloc` from 2 to 2^15 times the input
        // length. Charge each capacity like that fallible realloc (previous
        // buffer stays live until the new charge succeeds), while inflating
        // into a scratch buffer — only the RECT prefix is retained.
        rect.fill(0);
        decoder.reset(true);
        let mut factor = 2usize;
        let mut capacity = compressed.len().checked_mul(factor)?;
        let mut charged = 0usize;
        let charge = |charged: &mut usize, capacity: usize| -> bool {
            // Keep the old charge while probing the new size, matching
            // safe_ferealloc's peak before the previous buffer is freed.
            if crate::mem::note_huge_bytes(capacity) {
                return true;
            }
            if *charged > 0 {
                crate::mem::release_huge_bytes(*charged);
            }
            *charged = capacity;
            false
        };
        if charge(&mut charged, capacity) {
            return None;
        }
        let mut scratch = [0; 8192];
        let result = (|| {
            loop {
                let consumed = decoder.total_in() as usize;
                let produced = decoder.total_out() as usize;
                let available = scratch.len().min(capacity - produced);
                let status = decoder
                    .decompress(
                        &compressed[consumed..],
                        &mut scratch[..available],
                        FlushDecompress::None,
                    )
                    .ok()?;
                let written = decoder.total_out() as usize - produced;
                if produced < rect.len() {
                    let copied = written.min(rect.len() - produced);
                    rect[produced..produced + copied].copy_from_slice(&scratch[..copied]);
                }
                if status == Status::StreamEnd {
                    return Some(());
                }
                if decoder.total_out() as usize == capacity {
                    if factor == 1 << 15 {
                        return None;
                    }
                    factor *= 2;
                    capacity = compressed.len().checked_mul(factor)?;
                    if charge(&mut charged, capacity) {
                        return None;
                    }
                } else if written == 0 && decoder.total_in() as usize == consumed {
                    return None;
                }
            }
        })();
        if charged > 0 {
            crate::mem::release_huge_bytes(charged);
        }
        result?;
    }
    let a = &rect;
    let bits = swf_get_bits(a, 0, 5) as usize;
    let coordinate = |index| i64::from(swf_get_bits(a, 5 + index * bits, bits));
    let width = ((coordinate(1) - coordinate(0)) / 20) as u32;
    let height = ((coordinate(3) - coordinate(2)) / 20) as u32;
    Some(GfxInfo {
        width,
        height,
        bits: 0,
        channels: 0,
    })
}

fn handle_ico(bytes: &[u8]) -> Option<GfxInfo> {
    // php_getimagetype read 4 bytes before matching the ICO signature
    let dim0 = bytes.get(4..6)?;
    let num_icons = (u32::from(dim0[1]) << 8) + u32::from(dim0[0]);
    if !(1..=255).contains(&num_icons) {
        return None;
    }
    let mut info = GfxInfo {
        width: 0,
        height: 0,
        bits: 0,
        channels: 0,
    };
    let mut i = 6usize;
    for _ in 0..num_icons {
        let Some(dim) = bytes.get(i..i + 16) else {
            break;
        };
        i += 16;
        let bits = (u32::from(dim[7]) << 8) + u32::from(dim[6]);
        if bits >= info.bits {
            info.width = u32::from(dim[0]);
            info.height = u32::from(dim[1]);
            info.bits = bits;
        }
    }
    if info.width == 0 {
        info.width = 256;
    }
    if info.height == 0 {
        info.height = 256;
    }
    Some(info)
}

fn handle_webp(bytes: &[u8]) -> Option<GfxInfo> {
    // php_getimagetype leaves the stream at offset 12 (past "RIFF" + size +
    // "WEBP"); php_handle_webp reads 18 bytes from there.
    let buf = bytes.get(12..30)?;
    if &buf[0..3] != b"VP8" {
        return None;
    }
    let format = buf[3];
    if format != b' ' && format != b'L' && format != b'X' {
        return None;
    }
    let (width, height) = match format {
        b' ' => (
            u32::from(buf[14]) + (u32::from(buf[15] & 0x3F) << 8),
            u32::from(buf[16]) + (u32::from(buf[17] & 0x3F) << 8),
        ),
        b'L' => (
            u32::from(buf[9]) + (u32::from(buf[10] & 0x3F) << 8) + 1,
            u32::from(buf[10] >> 6)
                + (u32::from(buf[11]) << 2)
                + (u32::from(buf[12] & 0xF) << 10)
                + 1,
        ),
        _ => (
            u32::from(buf[12]) + (u32::from(buf[13]) << 8) + (u32::from(buf[14]) << 16) + 1,
            u32::from(buf[15]) + (u32::from(buf[16]) << 8) + (u32::from(buf[17]) << 16) + 1,
        ),
    };
    Some(GfxInfo {
        width,
        height,
        bits: 8,
        channels: 0,
    })
}

fn handle_wbmp(bytes: &[u8]) -> Option<GfxInfo> {
    let mut i = 0usize;
    if bytes.first() != Some(&0) {
        return None;
    }
    i += 1;
    // skip the extended header
    loop {
        let &b = bytes.get(i)?;
        i += 1;
        if b & 0x80 == 0 {
            break;
        }
    }
    let mut width = 0u32;
    loop {
        let &b = bytes.get(i)?;
        i += 1;
        width = (width << 7) | u32::from(b & 0x7f);
        if width > 2048 {
            return None;
        }
        if b & 0x80 == 0 {
            break;
        }
    }
    let mut height = 0u32;
    loop {
        let &b = bytes.get(i)?;
        i += 1;
        height = (height << 7) | u32::from(b & 0x7f);
        if height > 2048 {
            return None;
        }
        if b & 0x80 == 0 {
            break;
        }
    }
    if width == 0 || height == 0 {
        return None;
    }
    Some(GfxInfo {
        width,
        height,
        bits: 0,
        channels: 0,
    })
}

fn handle_xbm(bytes: &[u8]) -> Option<GfxInfo> {
    let mut rest = bytes;
    let mut width = 0u32;
    let mut height = 0u32;
    while !rest.is_empty() {
        let (line, next) = match rest.iter().position(|&b| b == b'\n') {
            Some(p) => (&rest[..=p], &rest[p + 1..]),
            None => (rest, &rest[rest.len()..]),
        };
        rest = next;
        let Some((name, value)) = sscanf_define(line) else {
            continue;
        };
        let typ = name.rsplit(|&b| b == b'_').next().unwrap_or(name);
        if typ == b"width" {
            width = value as u32;
            if height != 0 {
                break;
            }
        }
        if typ == b"height" {
            height = value as u32;
            if width != 0 {
                break;
            }
        }
    }
    if width != 0 && height != 0 {
        Some(GfxInfo {
            width,
            height,
            bits: 0,
            channels: 0,
        })
    } else {
        None
    }
}

/// `php_handle_jpeg`'s SOF scan. `info` collects the APPn payloads when the
/// caller passed the by-ref array. `php_getimagetype` stopped after the three
/// signature bytes, so the scan starts at offset 3.
fn handle_jpeg(
    vm: &mut Vm,
    bytes: &[u8],
    mut info: Option<&mut crate::array::ZArray>,
) -> Option<GfxInfo> {
    let mut i = 3usize;
    let mut result: Option<GfxInfo> = None;
    let mut ff_read = true;
    loop {
        // php_next_marker: the bytes skipped before the 0xff are reported. A
        // run that reaches EOF returns before the warning (image.c:363).
        if !ff_read {
            let start = i;
            while i < bytes.len() && bytes[i] != 0xff {
                i += 1;
            }
            if i >= bytes.len() {
                return result;
            }
            if i > start {
                warn_docref(
                    vm,
                    &format!(
                        "Corrupt JPEG data: {} extraneous bytes before marker",
                        i - start
                    ),
                );
            }
        }
        ff_read = false;
        let mut marker;
        loop {
            if i >= bytes.len() {
                return result;
            }
            marker = bytes[i];
            i += 1;
            if marker != 0xff {
                break;
            }
        }
        let read2 = |p: usize| -> u16 {
            if p + 1 < bytes.len() {
                (u16::from(bytes[p]) << 8) + u16::from(bytes[p + 1])
            } else {
                0
            }
        };
        match marker {
            0xc0 | 0xc1 | 0xc2 | 0xc3 | 0xc5 | 0xc6 | 0xc7 | 0xc9 | 0xca | 0xcb | 0xcd | 0xce
            | 0xcf => {
                if result.is_none() {
                    let length = read2(i);
                    i += 2;
                    let bits = *bytes.get(i)?;
                    i += 1;
                    let height = read2(i);
                    i += 2;
                    let width = read2(i);
                    i += 2;
                    let channels = *bytes.get(i)?;
                    let r = GfxInfo {
                        width: u32::from(width),
                        height: u32::from(height),
                        bits: u32::from(bits),
                        channels: u32::from(channels),
                    };
                    if info.is_none() || length < 8 {
                        return Some(r);
                    }
                    result = Some(r);
                    i = i.saturating_add(1 + usize::from(length.saturating_sub(8)));
                } else {
                    let length = read2(i);
                    if length < 2 {
                        return result;
                    }
                    i = i.saturating_add(usize::from(length));
                }
            }
            0xe0..=0xef => {
                let length = read2(i);
                if length < 2 {
                    return result;
                }
                let payload_len = usize::from(length) - 2;
                let start = i + 2;
                if start + payload_len > bytes.len() {
                    return result;
                }
                if let Some(arr) = info.as_deref_mut() {
                    let key = format!("APP{}", marker - 0xe0);
                    if arr.get_str(key.as_bytes()).is_none() {
                        arr.set(
                            crate::array::Key::from(key.as_str()),
                            Zval::Str(crate::zval::ZStr::from_slice(
                                &bytes[start..start + payload_len],
                            )),
                        );
                    }
                }
                i = start + payload_len;
            }
            // SOI restarts the scan; EOI and SOS end it
            0xd8 => i = 0,
            0xd9 | 0xda => return result,
            _ => {
                let length = read2(i);
                if length < 2 {
                    return result;
                }
                i = i.saturating_add(usize::from(length));
            }
        }
    }
}

fn handle_tiff(bytes: &[u8], motorola_intel: bool) -> Option<GfxInfo> {
    let get16 = |v: &[u8]| -> u32 {
        if motorola_intel {
            (u32::from(v[0]) << 8) + u32::from(v[1])
        } else {
            (u32::from(v[1]) << 8) + u32::from(v[0])
        }
    };
    let get32 = |v: &[u8]| -> u32 {
        if motorola_intel {
            (u32::from(v[0]) << 24)
                + (u32::from(v[1]) << 16)
                + (u32::from(v[2]) << 8)
                + u32::from(v[3])
        } else {
            (u32::from(v[3]) << 24)
                + (u32::from(v[2]) << 16)
                + (u32::from(v[1]) << 8)
                + u32::from(v[0])
        }
    };
    // the IFD offset is absolute from the file start
    let start = get32(bytes.get(4..8)?) as usize;
    let num_entries = get16(bytes.get(start..start + 2)?) as usize;
    let mut width = 0u32;
    let mut height = 0u32;
    for e in 0..num_entries {
        let off = start + 2 + e * 12;
        let entry = bytes.get(off..off + 12)?;
        let tag = get16(&entry[0..2]);
        let typ = get16(&entry[2..4]);
        let value = match typ {
            1 | 6 => u32::from(entry[8]),
            3 => get16(&entry[8..10]),
            4 => get32(&entry[8..12]),
            8 => get16(&entry[8..10]) as i16 as i32 as u32,
            9 => get32(&entry[8..12]) as i32 as u32,
            _ => continue,
        };
        match tag {
            256 | 0x8040 => width = value,
            257 | 0x8041 => height = value,
            _ => {}
        }
    }
    if width != 0 && height != 0 {
        Some(GfxInfo {
            width,
            height,
            bits: 0,
            channels: 0,
        })
    } else {
        None
    }
}

/// `php_getimagetype`: the type code, with the warnings/notices it raises.
fn getimagesize_type(bytes: &[u8], input: Option<&[u8]>, vm: &mut Vm) -> i32 {
    let short = |vm: &mut Vm| {
        // php_error_docref prefixes the running function's name
        let fname = vm.current_function_name();
        vm.notice(format!(
            "{fname}(): Error reading from {}!",
            input
                .map(|i| String::from_utf8_lossy(i).into_owned())
                .unwrap_or_default()
        ));
        IMAGE_FILETYPE_UNKNOWN
    };
    if bytes.len() < 3 {
        return short(vm);
    }
    if &bytes[..3] == b"GIF" {
        return 1;
    }
    if &bytes[..3] == b"\xFF\xD8\xFF" {
        return 2;
    }
    if &bytes[..3] == b"\x89PN" {
        if bytes.len() < 8 {
            return short(vm);
        }
        if &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
            return 3;
        }
        vm.warn("PNG file corrupted by ASCII conversion");
        return IMAGE_FILETYPE_UNKNOWN;
    }
    if &bytes[..3] == b"FWS" {
        return 4;
    }
    if &bytes[..3] == b"CWS" {
        return 13;
    }
    if &bytes[..3] == b"8BP" {
        return 5;
    }
    if &bytes[..2] == b"BM" {
        return 6;
    }
    if &bytes[..3] == b"\xFF\x4F\xFF" {
        return 9;
    }
    if &bytes[..3] == b"RIF" {
        if bytes.len() < 12 {
            return short(vm);
        }
        return if &bytes[8..12] == b"WEBP" {
            18
        } else {
            IMAGE_FILETYPE_UNKNOWN
        };
    }
    if bytes.len() < 4 {
        return short(vm);
    }
    if &bytes[..4] == b"II\x2A\x00" {
        return 7;
    }
    if &bytes[..4] == b"MM\x00\x2A" {
        return 8;
    }
    if &bytes[..4] == b"FORM" {
        return 14;
    }
    if &bytes[..4] == b"\x00\x00\x01\x00" {
        return 17;
    }
    let twelve = bytes.len() >= 12;
    if twelve && &bytes[..12] == b"\x00\x00\x00\x0CjP  \r\n\x87\n" {
        return 10;
    }
    if avif_identify_bytes(bytes) {
        return 19;
    }
    if twelve
        && &bytes[4..8] == b"ftyp"
        && (&bytes[8..12] == b"mif1" || &bytes[8..12] == b"heic" || &bytes[8..12] == b"heix")
    {
        return 20;
    }
    if wbmp_identify_bytes(bytes) {
        return 15;
    }
    if !twelve {
        return short(vm);
    }
    if xbm_identify_bytes(bytes) {
        return 16;
    }
    IMAGE_FILETYPE_UNKNOWN
}

fn avif_identify_bytes(bytes: &[u8]) -> bool {
    if bytes.len() < 8 {
        return false;
    }
    let typ = &bytes[4..8];
    let mut size = be32(&bytes[0..4]);
    let mut header = 8u32;
    if size == 1 {
        if bytes.len() < 16 || be32(&bytes[8..12]) != 0 {
            return false;
        }
        size = be32(&bytes[12..16]);
        header = 16;
    } else if size == 0 {
        size = u32::MAX;
    }
    if size < header || typ != b"ftyp" {
        return false;
    }
    // ParseFtyp (avifinfo.c:813) walks every brand in the ftyp content,
    // skipping the minor_version word after the major brand
    let content = (size - header) as usize;
    if content < 8 {
        return false;
    }
    let mut i = 0usize;
    while i + 4 <= content {
        let Some(brand) = bytes.get(header as usize + i..header as usize + i + 4) else {
            return false;
        };
        if i != 4 && (brand == b"avif" || brand == b"avis") {
            return true;
        }
        if i > 32 * 4 {
            return false;
        }
        i += 4;
    }
    false
}

fn wbmp_identify_bytes(bytes: &[u8]) -> bool {
    let mut i = 0usize;
    if bytes.first() != Some(&0) {
        return false;
    }
    i += 1;
    loop {
        let Some(&b) = bytes.get(i) else { return false };
        i += 1;
        if b & 0x80 == 0 {
            break;
        }
    }
    let mut width = 0u32;
    loop {
        let Some(&b) = bytes.get(i) else { return false };
        i += 1;
        width = (width << 7) | u32::from(b & 0x7f);
        if width > 2048 {
            return false;
        }
        if b & 0x80 == 0 {
            break;
        }
    }
    let mut height = 0u32;
    loop {
        let Some(&b) = bytes.get(i) else { return false };
        i += 1;
        height = (height << 7) | u32::from(b & 0x7f);
        if height > 2048 {
            return false;
        }
        if b & 0x80 == 0 {
            break;
        }
    }
    width != 0 && height != 0
}

fn xbm_identify_bytes(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    let mut width = 0u32;
    let mut height = 0u32;
    while !rest.is_empty() {
        let (line, next) = match rest.iter().position(|&b| b == b'\n') {
            Some(p) => (&rest[..=p], &rest[p + 1..]),
            None => (rest, &rest[rest.len()..]),
        };
        rest = next;
        let Some((name, value)) = sscanf_define(line) else {
            continue;
        };
        let typ = name.rsplit(|&b| b == b'_').next().unwrap_or(name);
        if typ == b"width" {
            width = value as u32;
            if height != 0 {
                break;
            }
        }
        if typ == b"height" {
            height = value as u32;
            if width != 0 {
                break;
            }
        }
    }
    width != 0 && height != 0
}

fn emit_getimagesize(
    vm: &mut Vm,
    bytes: &[u8],
    input: Option<&[u8]>,
    mut info: Option<&mut crate::array::ZArray>,
) -> Zval {
    let mut itype = getimagesize_type(bytes, input, vm);
    let mut svg_units = None;
    let (result, mime_override) = match itype {
        1 => (handle_gif(bytes), None),
        2 => (handle_jpeg(vm, bytes, info.take()), None),
        3 => (handle_png(bytes), None),
        4 => (handle_swf(bytes), None),
        13 => {
            #[cfg(feature = "ext-zlib")]
            if vm.extension_registry().builtin_enabled(b"zlib") {
                (handle_swc(bytes), None)
            } else {
                let name = vm.current_function_name();
                vm.notice(format!("{name}(): The image is a compressed SWF file, but you do not have a static version of the zlib extension enabled"));
                (None, None)
            }
            #[cfg(not(feature = "ext-zlib"))]
            {
                let name = vm.current_function_name();
                vm.notice(format!("{name}(): The image is a compressed SWF file, but you do not have a static version of the zlib extension enabled"));
                (None, None)
            }
        }
        5 => (handle_psd(bytes), None),
        6 => (handle_bmp(bytes), None),
        7 => (handle_tiff(bytes, false), None),
        8 => (handle_tiff(bytes, true), None),
        14 => (handle_iff(bytes), None),
        15 => (handle_wbmp(bytes), None),
        16 => (handle_xbm(bytes), None),
        17 => (handle_ico(bytes), None),
        18 => (handle_webp(bytes), None),
        19 => (handle_avif(bytes), None),
        // php_getimagetype left the stream 3 bytes into the JPC signature and
        // 12 bytes into the JP2 one
        9 => (handle_jpc(vm, bytes, 3), None),
        10 => (handle_jp2(vm, bytes, 12), None),
        // IMAGE_FILETYPE_HEIF runs php_handle_avif on the rewound stream
        20 => (handle_avif(bytes), None),
        IMAGE_FILETYPE_UNKNOWN if bytes.len() >= 12 => {
            let Some(((width, width_unit), (height, height_unit))) = svg_dimensions(bytes) else {
                return Zval::Bool(false);
            };
            itype = IMAGE_FILETYPE_SVG;
            svg_units = Some((width_unit, height_unit));
            (
                Some(GfxInfo {
                    width,
                    height,
                    bits: 0,
                    channels: 0,
                }),
                None,
            )
        }
        _ => (None, None),
    };
    let Some(r) = result else {
        return Zval::Bool(false);
    };
    let mime = mime_override.unwrap_or_else(|| image_type_to_mime_type(itype));
    let mut arr = crate::array::ZArray::new();
    arr.push(Zval::Long(r.width as i64));
    arr.push(Zval::Long(r.height as i64));
    arr.push(Zval::Long(itype as i64));
    let (width_unit, height_unit) = svg_units.as_ref().map_or(("px", "px"), |(width, height)| {
        (width.as_str(), height.as_str())
    });
    if width_unit == "px" && height_unit == "px" {
        arr.push(Zval::from(format!(
            "width=\"{}\" height=\"{}\"",
            r.width as i32, r.height as i32
        )));
    }
    if r.bits != 0 {
        arr.set("bits".into(), Zval::Long(r.bits as i64));
    }
    if r.channels != 0 {
        arr.set("channels".into(), Zval::Long(r.channels as i64));
    }
    arr.set("mime".into(), Zval::from(mime));
    arr.set("width_unit".into(), Zval::from(width_unit));
    arr.set("height_unit".into(), Zval::from(height_unit));
    Zval::arr(arr)
}

fn getimagesize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = vm.to_zstr(&arg(args, 0));
    let Some(name) = name else {
        return Zval::Null;
    };
    if name.as_bytes().contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    let use_info = args.len() > 1;
    let mut info_arr = crate::array::ZArray::new();
    if use_info {
        // zend_try_array_init() clears the output before opening the file;
        // releasing its previous value may run user destructors.
        if !try_init_output_array(vm, args, 1, Zval::arr(info_arr.clone())) {
            return Zval::Null;
        }
    }
    let Some(contents) = super::streams::open_for_read_owned(vm, name.as_bytes(), "getimagesize")
    else {
        return Zval::Bool(false);
    };
    let shown = name.as_bytes().to_vec();
    let bytes = contents.as_ref();
    if use_info {
        let r = emit_getimagesize(vm, bytes, Some(&shown), Some(&mut info_arr));
        write_output_arg(vm, args, 1, Zval::arr(info_arr));
        r
    } else {
        emit_getimagesize(vm, bytes, Some(&shown), None)
    }
}

fn getimagesizefromstring(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = vm.to_zstr(&arg(args, 0));
    let Some(data) = data else {
        return Zval::Null;
    };
    let mut info_arr = crate::array::ZArray::new();
    let use_info = args.len() > 1;
    let bytes = data.as_bytes().to_vec();
    if use_info {
        let r = emit_getimagesize(vm, &bytes, None, Some(&mut info_arr));
        write_output_arg(vm, args, 1, Zval::arr(info_arr));
        r
    } else {
        emit_getimagesize(vm, &bytes, None, None)
    }
}

/// `ZEND_TRY_ASSIGN_REF`: write through the caller's reference when the
/// argument is by-ref, otherwise just update the local slot.
fn write_output_arg(vm: &mut Vm, args: &mut CallArgs, idx: usize, v: Zval) {
    if !replace_output_arg(args, idx, v) {
        return;
    }
    // zend_try_array_init() releases the old value synchronously, before the
    // builtin continues to open or inspect the image.
    vm.run_dtors();
}

fn replace_output_arg(args: &CallArgs, idx: usize, v: Zval) -> bool {
    let Some(target) = args.slot_handle(idx) else {
        return false;
    };
    let slot = target.read();
    let v = v.unref();
    match &*slot {
        Zval::Ref(r) => drop(r.set(v.clone())),
        _ => match target.replace(v.clone()) {
            Ok(old) => drop(old),
            Err(_) => return false,
        },
    }
    drop(slot);
    drop(v);
    true
}

fn try_init_output_array(vm: &mut Vm, args: &mut CallArgs, idx: usize, v: Zval) -> bool {
    let Some(slot) = args.get(idx) else {
        return false;
    };
    // zend_try_array_init() destroys the previous value while the output zval
    // is NULL. A destructor that reads the same referenced variable observes
    // null, and a thrown exception prevents the new array from being stored.
    if let Zval::Ref(r) = &*slot {
        drop(r.set(Zval::Null));
        vm.run_dtors();
        if vm.exception.is_some() {
            return false;
        }
        let v = v.unref();
        drop(r.set(v.clone()));
        drop(v);
        true
    } else {
        drop(slot);
        drop(args.replace(idx, Zval::Null));
        vm.run_dtors();
        if vm.exception.is_some() {
            return false;
        }
        replace_output_arg(args, idx, v)
    }
}

/// One byte through the stream: `php_stream_getc` (None at EOF/error).
/// `php_is_image_avif` -> `AvifInfoIdentifyStream` -> `ParseFtyp`
/// (ext/standard/libavifinfo/avifinfo.c:796): only the first box is read.
fn avif_identify(s: &mut Stream, vm: &mut Vm) -> bool {
    if !s.seek(0, 0, vm) {
        return false;
    }
    let Some(h) = s.read_exact_up_to(8, vm) else {
        return false;
    };
    if h.len() != 8 {
        return false;
    }
    let typ = &h[4..8];
    let mut size = be32(&h[0..4]);
    let mut header = 8u32;
    if size == 1 {
        let Some(h2) = s.read_exact_up_to(8, vm) else {
            return false;
        };
        if h2.len() != 8 || be32(&h2[0..4]) != 0 {
            return false;
        }
        size = be32(&h2[4..8]);
        header = 16;
    } else if size == 0 {
        // AVIFINFO_MAX_SIZE (UINT32_MAX): "extends to all remaining bytes"
        size = u32::MAX;
    }
    if size < header || typ != b"ftyp" {
        return false;
    }
    let content = size - header;
    if content < 8 {
        return false; // major_brand, minor_version
    }
    let mut i = 0u32;
    while i + 4 <= content {
        let Some(d) = s.read_exact_up_to(4, vm) else {
            return false;
        };
        if d.len() != 4 {
            return false;
        }
        if i != 4 && (d == b"avif" || d == b"avis") {
            return true;
        }
        if i > 32 * 4 {
            return false; // "Be reasonable"
        }
        i += 4;
    }
    false
}

/// `php_get_wbmp` (ext/standard/image.c:919).
fn wbmp_identify(s: &mut Stream, vm: &mut Vm) -> bool {
    if !s.seek(0, 0, vm) {
        return false;
    }
    if getc(s, vm) != Some(0) {
        return false;
    }
    // skip the extended header
    loop {
        match getc(s, vm) {
            None => return false,
            Some(i) if i & 0x80 == 0 => break,
            Some(_) => {}
        }
    }
    let mut width = 0u32;
    loop {
        let Some(i) = getc(s, vm) else { return false };
        width = (width << 7) | u32::from(i & 0x7f);
        if width > 2048 {
            return false;
        }
        if i & 0x80 == 0 {
            break;
        }
    }
    let mut height = 0u32;
    loop {
        let Some(i) = getc(s, vm) else { return false };
        height = (height << 7) | u32::from(i & 0x7f);
        if height > 2048 {
            return false;
        }
        if i & 0x80 == 0 {
            break;
        }
    }
    width != 0 && height != 0
}

/// `sscanf(line, "#define %s %d", name, &value) == 2`.
fn sscanf_define(line: &[u8]) -> Option<(&[u8], i64)> {
    let line = line.strip_prefix(b"#define".as_slice())?;
    let ws = |b: u8| b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' || b == 0x0b || b == 0x0c;
    let mut p = 0;
    while p < line.len() && ws(line[p]) {
        p += 1;
    }
    let start = p;
    while p < line.len() && !ws(line[p]) {
        p += 1;
    }
    if p == start {
        return None;
    }
    let name = &line[start..p];
    while p < line.len() && ws(line[p]) {
        p += 1;
    }
    let mut neg = false;
    if p < line.len() && (line[p] == b'+' || line[p] == b'-') {
        neg = line[p] == b'-';
        p += 1;
    }
    let digits = p;
    while p < line.len() && line[p].is_ascii_digit() {
        p += 1;
    }
    if p == digits {
        return None;
    }
    let mut v: i64 = 0;
    for &d in &line[digits..p] {
        v = v.wrapping_mul(10).wrapping_add(i64::from(d - b'0'));
    }
    Some((name, if neg { -v } else { v }))
}

/// `php_get_xbm` (ext/standard/image.c:994): scan lines for the width and
/// height `#define`s.
fn xbm_identify(s: &mut Stream, vm: &mut Vm) -> bool {
    if !s.seek(0, 0, vm) {
        return false;
    }
    let mut width = 0u32;
    let mut height = 0u32;
    while let Some(line) = s.get_line(usize::MAX, vm) {
        let Some((name, value)) = sscanf_define(&line) else {
            continue;
        };
        // strrchr(name, '_'): the type is what follows the last underscore
        let typ = name.rsplit(|&b| b == b'_').next().unwrap_or(name);
        if typ == b"width" {
            width = value as u32;
            if height != 0 {
                break;
            }
        }
        if typ == b"height" {
            height = value as u32;
            if width != 0 {
                break;
            }
        }
    }
    width != 0 && height != 0
}

/// `php_getimagetype` (ext/standard/image.c:1370), in the same order. `b` holds
/// the first bytes read; the AVIF/WBMP/XBM checks rewind and read the stream
/// themselves, exactly as the C code does.
fn get_image_type(s: &mut Stream, b: &[u8], input: &[u8], vm: &mut Vm) -> i32 {
    let short = |vm: &mut Vm| {
        vm.notice(format!(
            "exif_imagetype(): Error reading from {}!",
            String::from_utf8_lossy(input)
        ));
        IMAGE_FILETYPE_UNKNOWN
    };
    if b.len() < 3 {
        return short(vm);
    }
    if &b[..3] == b"GIF" {
        return 1;
    }
    if &b[..3] == b"\xFF\xD8\xFF" {
        return IMAGE_FILETYPE_JPEG;
    }
    if &b[..3] == b"\x89PN" {
        if b.len() < 8 {
            return short(vm);
        }
        return if &b[..8] == b"\x89PNG\r\n\x1a\n" {
            3
        } else {
            vm.warn("exif_imagetype(): PNG file corrupted by ASCII conversion");
            IMAGE_FILETYPE_UNKNOWN
        };
    }
    if &b[..3] == b"FWS" {
        return 4;
    }
    if &b[..3] == b"CWS" {
        return 13;
    }
    if &b[..3] == b"8BP" {
        return 5;
    }
    if &b[..2] == b"BM" {
        return 6;
    }
    if &b[..3] == b"\xFF\x4F\xFF" {
        return 9;
    }
    if &b[..3] == b"RIF" {
        // RIFF: a short read or a non-WEBP form is unknown, with no fallbacks
        if b.len() < 12 {
            return short(vm);
        }
        return if &b[8..12] == b"WEBP" {
            18
        } else {
            IMAGE_FILETYPE_UNKNOWN
        };
    }
    if b.len() < 4 {
        return short(vm);
    }
    if &b[..4] == b"II\x2A\x00" {
        return IMAGE_FILETYPE_TIFF_II;
    }
    if &b[..4] == b"MM\x00\x2A" {
        return IMAGE_FILETYPE_TIFF_MM;
    }
    if &b[..4] == b"FORM" {
        return 14;
    }
    if &b[..4] == b"\x00\x00\x01\x00" {
        return 17;
    }
    // WBMP may be smaller than 12 bytes, so its read failure is deferred
    let twelve = b.len() >= 12;
    if twelve && &b[..12] == b"\x00\x00\x00\x0CjP  \r\n\x87\n" {
        return 10;
    }
    if avif_identify(s, vm) {
        return 19;
    }
    // after the AVIF check so an AVIF is not identified as HEIF (GH-20201)
    if twelve
        && &b[4..8] == b"ftyp"
        && (&b[8..12] == b"mif1" || &b[8..12] == b"heic" || &b[8..12] == b"heix")
    {
        return IMAGE_FILETYPE_HEIF;
    }
    if wbmp_identify(s, vm) {
        return 15;
    }
    if !twelve {
        return short(vm);
    }
    if xbm_identify(s, vm) {
        return 16;
    }
    if b.first() == Some(&b'<')
        && s.seek(0, 0, vm)
        && let Some(bytes) = s.read_exact_up_to(MAX_SVG_PROBE_BYTES, vm)
        && svg_dimensions(&bytes).is_some()
    {
        return IMAGE_FILETYPE_SVG;
    }
    IMAGE_FILETYPE_UNKNOWN
}

// =====================================================================================
// INI
// =====================================================================================

/// `ini_default` entries for ext/exif, in registration order.
pub const INI_DEFAULTS: &[(&str, &str)] = &[
    ("exif.encode_unicode", "ISO-8859-15"),
    ("exif.decode_unicode_motorola", "UCS-2BE"),
    ("exif.decode_unicode_intel", "UCS-2LE"),
    ("exif.encode_jis", ""),
    ("exif.decode_jis_motorola", "JIS"),
    ("exif.decode_jis_intel", "JIS"),
];

pub fn ini_names() -> impl Iterator<Item = &'static str> {
    INI_DEFAULTS.iter().map(|(k, _)| *k)
}

pub fn ini_default(name: &[u8]) -> Option<&'static str> {
    INI_DEFAULTS
        .iter()
        .find(|(k, _)| k.as_bytes() == name)
        .map(|(_, v)| *v)
}

/// `OnUpdateEncode`/`OnUpdateDecode`: reject an unparsable encoding list.
pub fn ini_handler(vm: &mut Vm, name: &[u8], value: &[u8]) -> bool {
    if name.starts_with(b"exif.encode_unicode") || name.starts_with(b"exif.decode_unicode") {
        if !value.is_empty() && super::mbstring::lookup(value).is_none() {
            vm.warn(format!(
                "Illegal encoding ignored: '{}'",
                String::from_utf8_lossy(value)
            ));
            return false;
        }
    } else if (name == b"exif.encode_jis" || name.starts_with(b"exif.decode_jis"))
        && !value.is_empty()
        && super::mbstring::lookup(value).is_none()
    {
        vm.warn(format!(
            "Illegal encoding ignored: '{}'",
            String::from_utf8_lossy(value)
        ));
        return false;
    }
    true
}

pub fn register(_vm: &mut Vm) {}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("exif", exif_tagname(php_param!(index: int)) -> (false|string)),
    php_function!("exif", exif_read_data(
        php_param!(file: none),
        php_param!(required_sections: (null|string) = php_default!(null)),
        php_param!(as_arrays: bool = php_default!(false)),
        php_param!(read_thumbnail: bool = php_default!(false))
    ) -> (false|array)),
    php_function!("exif", exif_thumbnail(
        php_param!(file: none),
        php_param!(&width: none = php_default!(null)),
        php_param!(&height: none = php_default!(null)),
        php_param!(&image_type: none = php_default!(null))
    ) -> (false|string)),
    php_function!("exif", exif_imagetype(php_param!(filename: string)) -> (false|int)),
    php_function!("standard", getimagesize(
        php_param!(filename: string),
        php_param!(&image_info: none = php_default!(null))
    ) -> (false|array)),
    php_function!("standard", getimagesizefromstring(
        php_param!(string: string),
        php_param!(&image_info: none = php_default!(null))
    ) -> (false|array)),
    php_function!("standard", "image_type_to_mime_type" => image_type_to_mime_type_fn(
        php_param!(image_type: int)
    ) -> string),
    php_function!("standard", image_type_to_extension(
        php_param!(image_type: int),
        php_param!(include_dot: bool = php_default!(true))
    ) -> (false|string)),
];
