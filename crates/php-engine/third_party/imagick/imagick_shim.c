/*
 * Thin MagickWand shim for php-rs imagick.
 *
 * Requires ImageMagick 7 (MagickWand/MagickWand.h). Version-sensitive
 * MagickWand entry points and config-dependent types are wrapped so Rust
 * can call one ABI.
 */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(__has_include)
#  if __has_include(<MagickWand/MagickWand.h>)
#    include <MagickWand/MagickWand.h>
#  else
#    error "ext-imagick requires ImageMagick 7 MagickWand headers (MagickWand/MagickWand.h)"
#  endif
#else
#  include <MagickWand/MagickWand.h>
#endif

#if MagickLibVersion < 0x700
#  error "ext-imagick requires ImageMagick 7 or later"
#endif

#include "shim_im6_to_im7.h"
#include "shim_im6_to_im7.c"

_Static_assert(sizeof(ChannelType) == sizeof(int), "ChannelType must be int-sized");

void phprs_imagick_genesis(void)
{
	MagickWandGenesis();
}

void phprs_imagick_terminus(void)
{
	MagickWandTerminus();
}

int phprs_imagick_is_im7(void)
{
	return 1;
}

unsigned long phprs_imagick_lib_version(void)
{
	return (unsigned long)MagickLibVersion;
}

const char *phprs_imagick_magick_version(unsigned long *version)
{
	size_t n = 0;
	const char *v = MagickGetVersion(&n);
	if (version) {
		*version = (unsigned long)n;
	}
	return v;
}

const char *phprs_imagick_copyright(void)
{
	return MagickGetCopyright();
}

const char *phprs_imagick_release_date(void)
{
	return MagickGetReleaseDate();
}

const char *phprs_imagick_quantum_range(void)
{
#if defined(MagickQuantumRange)
	return MagickQuantumRange;
#else
	return "65535";
#endif
}

int phprs_imagick_hdri(void)
{
#if defined(MAGICKCORE_HDRI_ENABLE) && MAGICKCORE_HDRI_ENABLE
	return 1;
#else
	return 0;
#endif
}

int phprs_imagick_quantum_depth(void)
{
#if defined(MAGICKCORE_QUANTUM_DEPTH)
	return MAGICKCORE_QUANTUM_DEPTH;
#else
	return 16;
#endif
}

/* Copy a MagickWand exception into `buf` and clear it. Returns severity. */
int phprs_magick_exception(MagickWand *wand, char *buf, unsigned long buf_len)
{
	ExceptionType severity = UndefinedException;
	char *description;
	if (!wand || !buf || buf_len == 0) {
		return 0;
	}
	description = MagickGetException(wand, &severity);
	MagickClearException(wand);
	buf[0] = '\0';
	if (description) {
		strncpy(buf, description, buf_len - 1);
		buf[buf_len - 1] = '\0';
		MagickRelinquishMemory(description);
	}
	return (int)severity;
}

int phprs_draw_exception(DrawingWand *wand, char *buf, unsigned long buf_len)
{
	ExceptionType severity = UndefinedException;
	char *description;
	if (!wand || !buf || buf_len == 0) {
		return 0;
	}
	description = DrawGetException(wand, &severity);
	DrawClearException(wand);
	buf[0] = '\0';
	if (description) {
		strncpy(buf, description, buf_len - 1);
		buf[buf_len - 1] = '\0';
		MagickRelinquishMemory(description);
	}
	return (int)severity;
}

int phprs_pixel_exception(PixelWand *wand, char *buf, unsigned long buf_len)
{
	ExceptionType severity = UndefinedException;
	char *description;
	if (!wand || !buf || buf_len == 0) {
		return 0;
	}
	description = PixelGetException(wand, &severity);
	PixelClearException(wand);
	buf[0] = '\0';
	if (description) {
		strncpy(buf, description, buf_len - 1);
		buf[buf_len - 1] = '\0';
		MagickRelinquishMemory(description);
	}
	return (int)severity;
}

int phprs_pixel_iterator_exception(PixelIterator *wand, char *buf, unsigned long buf_len)
{
	ExceptionType severity = UndefinedException;
	char *description;
	if (!wand || !buf || buf_len == 0) {
		return 0;
	}
	description = PixelGetIteratorException(wand, &severity);
	PixelClearIteratorException(wand);
	buf[0] = '\0';
	if (description) {
		strncpy(buf, description, buf_len - 1);
		buf[buf_len - 1] = '\0';
		MagickRelinquishMemory(description);
	}
	return (int)severity;
}

MagickBooleanType phprs_MagickResizeImage(
	MagickWand *wand,
	const size_t columns,
	const size_t rows,
	const FilterType filter,
	const double blur)
{
	(void)blur;
	return MagickResizeImage(wand, columns, rows, filter);
}

MagickBooleanType phprs_MagickSetImageAlpha(MagickWand *wand, const double alpha)
{
	return MagickSetImageAlpha(wand, alpha);
}

MagickBooleanType phprs_MagickSetImageOpacity(MagickWand *wand, const double opacity)
{
	return MagickSetImageAlpha(wand, 1.0 - opacity);
}

MagickBooleanType phprs_MagickGetImageAlphaChannel(MagickWand *wand)
{
	return MagickGetImageAlphaChannel(wand);
}

double phprs_PixelGetAlpha(const PixelWand *wand)
{
	return PixelGetAlpha(wand);
}

void phprs_PixelSetAlpha(PixelWand *wand, const double alpha)
{
	PixelSetAlpha(wand, alpha);
}

double phprs_PixelGetOpacity(const PixelWand *wand)
{
	return 1.0 - PixelGetAlpha(wand);
}

void phprs_PixelSetOpacity(PixelWand *wand, const double opacity)
{
	PixelSetAlpha(wand, 1.0 - opacity);
}

/* Copy a Magick-owned C string into a malloc buffer the caller frees with free(). */
char *phprs_dup_and_relinquish(char *src)
{
	char *out;
	size_t n;
	if (!src) {
		return NULL;
	}
	n = strlen(src);
	out = (char *)malloc(n + 1);
	if (out) {
		memcpy(out, src, n + 1);
	}
	MagickRelinquishMemory(src);
	return out;
}

void phprs_free(void *p)
{
	free(p);
}

void phprs_relinquish(void *p)
{
	if (p) {
		MagickRelinquishMemory(p);
	}
}

KernelInfo *phprs_kernel_from_values(const double *values, size_t width, size_t height, size_t origin_x, size_t origin_y)
{
	ExceptionInfo *ex = AcquireExceptionInfo();
	KernelInfo *k = AcquireKernelInfo(NULL, ex);
	size_t i, n;
	DestroyExceptionInfo(ex);
	if (!k) {
		return NULL;
	}
	k->width = width;
	k->height = height;
	k->x = (ssize_t)origin_x;
	k->y = (ssize_t)origin_y;
	if (k->values) {
		RelinquishAlignedMemory(k->values);
	}
	n = width * height;
	k->values = (MagickRealType *)AcquireAlignedMemory(n, sizeof(MagickRealType));
	if (!k->values) {
		return DestroyKernelInfo(k);
	}
	for (i = 0; i < n; i++) {
		k->values[i] = values ? values[i] : 0.0;
	}
	k->minimum = k->maximum = 0.0;
	k->negative_range = k->positive_range = 0.0;
	for (i = 0; i < n; i++) {
		if (fabs(k->values[i]) < MagickEpsilon) {
			k->values[i] = 0.0;
		}
		if (k->values[i] < 0) {
			k->negative_range += k->values[i];
		} else {
			k->positive_range += k->values[i];
		}
		if (k->values[i] < k->minimum) {
			k->minimum = k->values[i];
		}
		if (k->values[i] > k->maximum) {
			k->maximum = k->values[i];
		}
	}
	return k;
}

KernelInfo *phprs_acquire_kernel(const char *spec)
{
	ExceptionInfo *ex = AcquireExceptionInfo();
	KernelInfo *k = AcquireKernelInfo(spec, ex);
	DestroyExceptionInfo(ex);
	return k;
}

static void phprs_fiddle_geometry(ssize_t type, GeometryFlags flags, GeometryInfo *geometry_info)
{
	switch (type) {
		case UnityKernel:
			if ((flags & WidthValue) == 0) {
				geometry_info->rho = 1.0;
			}
			break;
		case SquareKernel:
		case DiamondKernel:
		case OctagonKernel:
		case DiskKernel:
		case PlusKernel:
		case CrossKernel:
			if ((flags & HeightValue) == 0) {
				geometry_info->sigma = 1.0;
			}
			break;
		case RingKernel:
			if ((flags & XValue) == 0) {
				geometry_info->xi = 1.0;
			}
			break;
		case RectangleKernel:
			if ((flags & WidthValue) == 0) {
				geometry_info->rho = geometry_info->sigma;
			}
			if (geometry_info->rho < 1.0) {
				geometry_info->rho = 3;
			}
			if (geometry_info->sigma < 1.0) {
				geometry_info->sigma = geometry_info->rho;
			}
			if ((flags & XValue) == 0) {
				geometry_info->xi = (double)(((ssize_t)geometry_info->rho - 1) / 2);
			}
			if ((flags & YValue) == 0) {
				geometry_info->psi = (double)(((ssize_t)geometry_info->sigma - 1) / 2);
			}
			break;
		case ChebyshevKernel:
		case ManhattanKernel:
		case OctagonalKernel:
		case EuclideanKernel:
			if ((flags & HeightValue) == 0) {
				geometry_info->sigma = 100.0;
			} else if ((flags & AspectValue) != 0) {
				geometry_info->sigma = QuantumRange / (geometry_info->sigma + 1);
			} else if ((flags & PercentValue) != 0) {
				geometry_info->sigma *= QuantumRange / 100.0;
			}
			break;
		default:
			break;
	}
}

KernelInfo *phprs_kernel_from_builtin(ssize_t kernel_type, const char *shape)
{
	GeometryInfo geometry_info;
	GeometryFlags flags;
	ExceptionInfo *ex;
	KernelInfo *kernel;
	memset(&geometry_info, 0, sizeof(geometry_info));
	flags = ParseGeometry(shape ? shape : "", &geometry_info);
	phprs_fiddle_geometry(kernel_type, flags, &geometry_info);
	ex = AcquireExceptionInfo();
	kernel = AcquireKernelBuiltIn((KernelInfoType)kernel_type, &geometry_info, ex);
	DestroyExceptionInfo(ex);
	return kernel;
}

KernelInfo *phprs_destroy_kernel(KernelInfo *k)
{
	if (k) {
		return DestroyKernelInfo(k);
	}
	return NULL;
}

void phprs_scale_kernel(KernelInfo *k, const double scale, const GeometryFlags flags)
{
	if (k) {
		ScaleKernelInfo(k, scale, flags);
	}
}

void phprs_unity_add_kernel(KernelInfo *k, const double scale)
{
	if (k) {
		UnityAddKernelInfo(k, scale);
	}
}

KernelInfo *phprs_clone_kernel(const KernelInfo *k)
{
	if (!k) {
		return NULL;
	}
	return CloneKernelInfo(k);
}

KernelInfo *phprs_kernel_next(const KernelInfo *k)
{
	return k ? k->next : NULL;
}

KernelInfo *phprs_clone_kernel_single(const KernelInfo *k)
{
	KernelInfo *clone;
	KernelInfo *rest;
	if (!k) {
		return NULL;
	}
	clone = CloneKernelInfo(k);
	if (!clone) {
		return NULL;
	}
	rest = clone->next;
	clone->next = NULL;
	if (rest) {
		DestroyKernelInfo(rest);
	}
	return clone;
}

unsigned long phprs_kernel_width(const KernelInfo *k)
{
	return k ? (unsigned long)k->width : 0;
}

unsigned long phprs_kernel_height(const KernelInfo *k)
{
	return k ? (unsigned long)k->height : 0;
}

double phprs_kernel_value(const KernelInfo *k, unsigned long i)
{
	if (!k || !k->values) {
		return 0.0;
	}
	return k->values[i];
}

char *phprs_to_mime(const char *format)
{
	return MagickToMime(format);
}

char *phprs_identify_format(MagickWand *wand, const char *fmt)
{
	ImageInfo *info;
	Image *image;
	ExceptionInfo *ex;
	char *result;
	if (!wand || !fmt) {
		return NULL;
	}
	info = AcquireImageInfo();
	image = GetImageFromMagickWand(wand);
	ex = AcquireExceptionInfo();
	result = InterpretImageProperties(info, image, fmt, ex);
	DestroyExceptionInfo(ex);
	DestroyImageInfo(info);
	return result;
}

PixelWand **phprs_image_histogram(MagickWand *wand, size_t *n)
{
	return MagickGetImageHistogram(wand, n);
}

PixelWand **phprs_current_iterator_row(PixelIterator *it, size_t *n)
{
	return PixelGetCurrentIteratorRow(it, n);
}

PixelWand **phprs_next_iterator_row(PixelIterator *it, size_t *n)
{
	return PixelGetNextIteratorRow(it, n);
}

PixelWand **phprs_previous_iterator_row(PixelIterator *it, size_t *n)
{
	return PixelGetPreviousIteratorRow(it, n);
}

int phprs_set_registry(const char *key, const char *value)
{
	return SetImageRegistry(StringRegistryType, key, value, NULL) == MagickTrue;
}

char *phprs_get_registry(const char *key)
{
	ExceptionInfo *ex = AcquireExceptionInfo();
	char *value = (char *)GetImageRegistry(StringRegistryType, key, ex);
	DestroyExceptionInfo(ex);
	return value;
}

char **phprs_list_registry(size_t *n)
{
	char **list;
	char *key;
	size_t count = 0, cap = 8;
	ResetImageRegistryIterator();
	list = (char **)malloc(cap * sizeof(char *));
	if (!list) {
		*n = 0;
		return NULL;
	}
	while ((key = GetNextImageRegistry()) != NULL) {
		if (count + 1 >= cap) {
			char **grown;
			cap *= 2;
			grown = (char **)realloc(list, cap * sizeof(char *));
			if (!grown) {
				break;
			}
			list = grown;
		}
		list[count++] = key;
	}
	*n = count;
	return list;
}

char **phprs_query_formats(const char *pattern, size_t *n)
{
	return MagickQueryFormats(pattern, n);
}

char **phprs_query_fonts(const char *pattern, size_t *n)
{
	return MagickQueryFonts(pattern, n);
}

char **phprs_image_profiles(MagickWand *wand, const char *pattern, size_t *n)
{
	return MagickGetImageProfiles(wand, pattern, n);
}

char **phprs_image_properties(MagickWand *wand, const char *pattern, size_t *n)
{
	return MagickGetImageProperties(wand, pattern, n);
}

char **phprs_image_artifacts(MagickWand *wand, const char *pattern, size_t *n)
{
	return MagickGetImageArtifacts(wand, pattern, n);
}

char **phprs_wand_options(MagickWand *wand, const char *pattern, size_t *n)
{
	return MagickGetOptions(wand, pattern, n);
}

void phprs_destroy_pixel_wands(PixelWand **wands, size_t n)
{
	if (wands) {
		DestroyPixelWands(wands, n);
	}
}

void phprs_draw_affine(DrawingWand *wand, double sx, double rx, double ry, double sy, double tx, double ty)
{
	AffineMatrix matrix;
	matrix.sx = sx;
	matrix.rx = rx;
	matrix.ry = ry;
	matrix.sy = sy;
	matrix.tx = tx;
	matrix.ty = ty;
	DrawAffine(wand, &matrix);
}

int phprs_draw_set_resolution(DrawingWand **wand, double x, double y)
{
	char buf[128];
	DrawInfo *info;
	DrawingWand *next;
	if (!wand || !*wand) {
		return 0;
	}
	snprintf(buf, sizeof(buf), "%fx%f", x, y);
	info = PeekDrawingWand(*wand);
	if (!info) {
		return 0;
	}
	next = AcquireDrawingWand(info, NULL);
	DestroyDrawInfo(info);
	if (!next) {
		return 0;
	}
	if (DrawSetDensity(next, buf) == MagickFalse) {
		DestroyDrawingWand(next);
		return 0;
	}
	DestroyDrawingWand(*wand);
	*wand = next;
	return 1;
}

int phprs_image_statistic(
	MagickWand *wand,
	unsigned long index,
	double *mean,
	double *minima,
	double *maxima,
	double *standard_deviation,
	unsigned long *depth)
{
	ChannelStatistics *stats;
	if (!wand) {
		return 0;
	}
	stats = MagickGetImageStatistics(wand);
	if (!stats) {
		return 0;
	}
	if (mean) {
		*mean = stats[index].mean;
	}
	if (minima) {
		*minima = stats[index].minima;
	}
	if (maxima) {
		*maxima = stats[index].maxima;
	}
	if (standard_deviation) {
		*standard_deviation = stats[index].standard_deviation;
	}
	if (depth) {
		*depth = (unsigned long)stats[index].depth;
	}
	MagickRelinquishMemory(stats);
	return 1;
}

void phprs_kernel_append(KernelInfo *kernel, const KernelInfo *add)
{
	KernelInfo *tail;
	KernelInfo *clone;
	if (!kernel || !add) {
		return;
	}
	tail = kernel;
	while (tail->next) {
		tail = tail->next;
	}
	clone = CloneKernelInfo(add);
	tail->next = clone;
}

void phprs_free_registry_list(char **list, size_t n)
{
	size_t i;
	if (!list) {
		return;
	}
	for (i = 0; i < n; i++) {
		MagickRelinquishMemory(list[i]);
	}
	free(list);
}

/* Quantum is float, double, or an integer depending on HDRI and depth.
 * These wrappers always speak IEEE-754 double so Rust never has to guess. */
#define PHPRS_QGET(name, fn) \
	double name(const PixelWand *wand) { return wand ? (double)fn(wand) : 0.0; }
#define PHPRS_QSET(name, fn) \
	void name(PixelWand *wand, double value) { if (wand) fn(wand, (Quantum)value); }

PHPRS_QGET(phprs_PixelGetRedQuantum, PixelGetRedQuantum)
PHPRS_QGET(phprs_PixelGetGreenQuantum, PixelGetGreenQuantum)
PHPRS_QGET(phprs_PixelGetBlueQuantum, PixelGetBlueQuantum)
PHPRS_QGET(phprs_PixelGetBlackQuantum, PixelGetBlackQuantum)
PHPRS_QGET(phprs_PixelGetCyanQuantum, PixelGetCyanQuantum)
PHPRS_QGET(phprs_PixelGetMagentaQuantum, PixelGetMagentaQuantum)
PHPRS_QGET(phprs_PixelGetYellowQuantum, PixelGetYellowQuantum)
PHPRS_QGET(phprs_PixelGetAlphaQuantum, PixelGetAlphaQuantum)
PHPRS_QGET(phprs_PixelGetIndex, PixelGetIndex)
PHPRS_QSET(phprs_PixelSetRedQuantum, PixelSetRedQuantum)
PHPRS_QSET(phprs_PixelSetGreenQuantum, PixelSetGreenQuantum)
PHPRS_QSET(phprs_PixelSetBlueQuantum, PixelSetBlueQuantum)
PHPRS_QSET(phprs_PixelSetBlackQuantum, PixelSetBlackQuantum)
PHPRS_QSET(phprs_PixelSetCyanQuantum, PixelSetCyanQuantum)
PHPRS_QSET(phprs_PixelSetMagentaQuantum, PixelSetMagentaQuantum)
PHPRS_QSET(phprs_PixelSetYellowQuantum, PixelSetYellowQuantum)
PHPRS_QSET(phprs_PixelSetAlphaQuantum, PixelSetAlphaQuantum)
PHPRS_QSET(phprs_PixelSetIndex, PixelSetIndex)

unsigned long phprs_quantum_range(void)
{
	size_t range = 0;
	MagickGetQuantumRange(&range);
	return (unsigned long)range;
}

int phprs_MagickGetAntialias(const MagickWand *wand)
{
	return wand && MagickGetAntialias(wand) == MagickTrue ? 1 : 0;
}

int phprs_MagickSetImageVirtualPixelMethod(MagickWand *wand, int method)
{
	if (!wand) {
		return 0;
	}
	(void)MagickSetImageVirtualPixelMethod(wand, (VirtualPixelMethod)method);
	return 1;
}

int phprs_pixel_iterator_valid(PixelIterator *it)
{
	ssize_t row;
	if (!it) {
		return 0;
	}
	row = PixelGetIteratorRow(it);
	return PixelSetIteratorRow(it, row) == MagickTrue ? 1 : 0;
}

char **phprs_query_configure_options(const char *pattern, size_t *n)
{
	return MagickQueryConfigureOptions(pattern ? pattern : "*", n);
}

char *phprs_query_configure_option(const char *option)
{
	return MagickQueryConfigureOption(option);
}

MagickWand *phprs_similarity_image(
	MagickWand *wand,
	const MagickWand *reference,
	int metric,
	double threshold,
	ssize_t *x,
	ssize_t *y,
	size_t *width,
	size_t *height,
	double *similarity)
{
	RectangleInfo offset;
	MagickWand *out;
	memset(&offset, 0, sizeof(offset));
	out = MagickSimilarityImage(
		wand,
		reference,
		(MetricType)metric,
		threshold,
		&offset,
		similarity);
	if (x) {
		*x = offset.x;
	}
	if (y) {
		*y = offset.y;
	}
	if (width) {
		*width = offset.width;
	}
	if (height) {
		*height = offset.height;
	}
	return out;
}

int phprs_MagickAnimateImages(MagickWand *wand, const char *server)
{
	if (!wand || !server) {
		return 0;
	}
	return MagickAnimateImages(wand, server) == MagickTrue ? 1 : 0;
}

typedef int (*phprs_progress_cb)(const char *text, long long offset, unsigned long long span, void *user);

static MagickBooleanType phprs_progress_trampoline(
	const char *text,
	const MagickOffsetType offset,
	const MagickSizeType span,
	void *user)
{
	phprs_progress_cb cb = (phprs_progress_cb)user;
	if (!cb) {
		return MagickTrue;
	}
	return cb(text, (long long)offset, (unsigned long long)span, NULL) ? MagickTrue : MagickFalse;
}

int phprs_set_progress_monitor(MagickWand *wand, phprs_progress_cb cb)
{
	if (!wand) {
		return 0;
	}
	(void)MagickSetImageProgressMonitor(wand, cb ? phprs_progress_trampoline : NULL, (void *)cb);
	return 1;
}

int phprs_export_pixels(
	MagickWand *wand,
	ssize_t x,
	ssize_t y,
	size_t columns,
	size_t rows,
	const char *map,
	int storage,
	void *pixels)
{
	return MagickExportImagePixels(
		wand, x, y, columns, rows, map, (StorageType)storage, pixels) == MagickTrue;
}

int phprs_import_pixels(
	MagickWand *wand,
	ssize_t x,
	ssize_t y,
	size_t columns,
	size_t rows,
	const char *map,
	int storage,
	const void *pixels)
{
	return MagickImportImagePixels(
		wand, x, y, columns, rows, map, (StorageType)storage, pixels) == MagickTrue;
}
