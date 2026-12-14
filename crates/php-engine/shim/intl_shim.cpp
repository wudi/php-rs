// C++ trampolines for the ICU entry points ext/intl reaches only through the
// C++ API. php-src's intl is C++ (TimeZone, MessageFormat); the C surface has
// no equivalent for these, so call the same classes the reference calls.
#include <unicode/calendar.h>
#include <unicode/datefmt.h>
#include <unicode/uenum.h>
#include <unicode/rbbi.h>
#include <unicode/brkiter.h>
#include <unicode/timezone.h>
#include <unicode/locid.h>
#include <unicode/ustring.h>
#include <unicode/msgfmt.h>
#include <unicode/messagepattern.h>
#include <unicode/fmtable.h>

#include <cstdio>
#include <cstring>
#include <map>
#include <memory>
#include <string>
#include <vector>

using icu::Locale;
using icu::TimeZone;
using icu::UnicodeString;

// Copy a UnicodeString into a caller buffer, NUL-terminated when it fits; the
// return value is the full length, as ICU's own two-call convention.
static int32_t copy_u(const UnicodeString &s, UChar *out, int32_t cap) {
    int32_t n = s.length();
    if (out != nullptr && cap > 0) {
        int32_t c = n < cap ? n : cap;
        std::memcpy(out, s.getBuffer(), (size_t)c * sizeof(UChar));
        if (c < cap) {
            out[c] = 0;
        }
    }
    return n;
}

// NUL-terminated sibling of copy_u for ICU's char* names.
static int32_t copy_c(const char *s, char *out, int32_t cap) {
    int32_t n = (int32_t)std::strlen(s);
    if (out != nullptr && cap > 0) {
        int32_t c = n < cap ? n : cap;
        std::memcpy(out, s, (size_t)c);
        if (c < cap) {
            out[c] = 0;
        }
    }
    return n;
}

// ---- MessageFormatter ------------------------------------------------------
//
// msgformat_helpers.cpp derives each argument's Formattable type from the
// pattern through two private MessageFormat members. ICU keeps the
// (otherwise unused) friend class MessageFormatAdapter for exactly this, so
// redeclare it under the same name, as php-src does.
U_CAPI void *U_EXPORT2 uhash_iget(const UHashtable *hash, int32_t key);

U_NAMESPACE_BEGIN

class MessageFormatAdapter {
public:
    static const Formattable::Type *phpGetArgTypeList(const MessageFormat &m,
                                                      int32_t &count) {
        return m.getArgTypeList(count);
    }
    static const MessagePattern phpGetMessagePattern(MessageFormat *m) {
        return m->msgPattern;
    }
    static bool phpHasDateFormat(MessageFormat *m) {
        if (m->cachedFormatters == nullptr) {
            return false;
        }
        const MessagePattern &pattern = m->msgPattern;
        int32_t count = pattern.countParts();
        for (int32_t i = 0; i < count; i++) {
            const MessagePattern::Part &part = pattern.getPart(i);
            if (part.getType() != UMSGPAT_PART_TYPE_ARG_START
                || part.getArgType() != UMSGPAT_ARG_TYPE_SIMPLE) {
                continue;
            }
            icu::Format *fmt = static_cast<icu::Format *>(
                uhash_iget(m->cachedFormatters, i));
            if (dynamic_cast<icu::DateFormat *>(fmt) != nullptr) {
                return true;
            }
        }
        return false;
    }

    static void phpSetTimeZone(MessageFormat *m, const TimeZone &tz) {
        if (m->cachedFormatters == nullptr) {
            return;
        }
        const MessagePattern &pattern = m->msgPattern;
        int32_t count = pattern.countParts();
        for (int32_t i = 0; i < count; i++) {
            const MessagePattern::Part &part = pattern.getPart(i);
            if (part.getType() != UMSGPAT_PART_TYPE_ARG_START
                || part.getArgType() != UMSGPAT_ARG_TYPE_SIMPLE) {
                continue;
            }
            icu::Format *fmt = static_cast<icu::Format *>(
                uhash_iget(m->cachedFormatters, i));
            icu::DateFormat *df = dynamic_cast<icu::DateFormat *>(fmt);
            if (df != nullptr) {
                df->setTimeZone(tz);
            }
        }
    }
};

U_NAMESPACE_END

// Tagged values crossing into Rust for format(); mirrors `MsgArg` in
// intl/msgformat.rs. kind: 0 string, 1 double, 2 long, 3 int64, 4 date.
typedef struct {
    const UChar *name;
    int32_t name_len;
    int32_t kind;
    double dbl;
    int64_t i64;
    const UChar *str;
    int32_t str_len;
} phprs_msgarg;

// Tagged values crossing back for parse(); mirrors `MsgVal`.
typedef struct {
    int32_t kind;
    double dbl;
    int64_t i64;
    const UChar *str;
    int32_t str_len;
} phprs_msgval;

extern "C" {

UEnumeration *phprs_calendar_keywords(const char *key, const char *locale,
                                      int8_t common, UErrorCode *status) {
    auto *items = icu::Calendar::getKeywordValuesForLocale(
        key, Locale::createFromName(locale), common != 0, *status);
    return items == nullptr ? nullptr : uenum_openFromStringEnumeration(items, status);
}

int32_t phprs_tz_region(const UChar *id, int32_t len, char *out, int32_t cap,
                        UErrorCode *status) {
    return TimeZone::getRegion(UnicodeString(id, len), out, cap, *status);
}

int32_t phprs_tz_count_equivalent_ids(const UChar *id, int32_t len) {
    return TimeZone::countEquivalentIDs(UnicodeString(id, len));
}

int32_t phprs_tz_equivalent_id(const UChar *id, int32_t len, int32_t index,
                               UChar *out, int32_t cap) {
    return copy_u(TimeZone::getEquivalentID(UnicodeString(id, len), index), out, cap);
}

TimeZone *phprs_tz_open(const UChar *id, int32_t len, int32_t kind) {
    switch (kind) {
        case 1: return TimeZone::createDefault();
        case 2: return TimeZone::getGMT()->clone();
        case 3: return TimeZone::getUnknown().clone();
        default: return TimeZone::createTimeZone(UnicodeString(id, len));
    }
}

void phprs_tz_close(TimeZone *zone) { delete zone; }
TimeZone *phprs_tz_clone(const TimeZone *zone) { return zone->clone(); }

int32_t phprs_tz_id(const TimeZone *zone, UChar *out, int32_t cap) {
    UnicodeString id;
    return copy_u(zone->getID(id), out, cap);
}

void phprs_tz_offset(const TimeZone *zone, double date, int32_t local,
                     int32_t *raw, int32_t *dst, UErrorCode *status) {
    zone->getOffset(date, local != 0, *raw, *dst, *status);
}

int32_t phprs_tz_raw_offset(const TimeZone *zone) { return zone->getRawOffset(); }
int32_t phprs_tz_dst_savings(const TimeZone *zone) { return zone->getDSTSavings(); }

int32_t phprs_tz_display_name(const TimeZone *zone, int32_t daylight,
                              int32_t type, const char *locale, UChar *out,
                              int32_t cap) {
    UnicodeString result;
    zone->getDisplayName(daylight != 0, (TimeZone::EDisplayType)type,
                         Locale::createFromName(locale), result);
    return copy_u(result, out, cap);
}

int32_t phprs_tz_use_daylight_time(const TimeZone *zone) {
    return zone->useDaylightTime() ? 1 : 0;
}

int32_t phprs_tz_has_same_rules(const TimeZone *a, const TimeZone *b) {
    return a->hasSameRules(*b) ? 1 : 0;
}

int32_t phprs_tz_equals(const TimeZone *a, const TimeZone *b) {
    return (*a == *b) ? 1 : 0;
}

// udat.h has no setter for the time zone; php-src calls
// DateFormat::adoptTimeZone() directly.
void phprs_udat_set_time_zone(UDateFormat *fmt, const UChar *id, int32_t len) {
    icu::DateFormat *df = reinterpret_cast<icu::DateFormat *>(fmt);
    df->adoptTimeZone(icu::TimeZone::createTimeZone(UnicodeString(id, len)));
}

struct MsgTypes {
    std::map<std::u16string, int32_t> by_name;
    std::map<int32_t, int32_t> by_index;
};

static void set_errmsg(char *buf, int32_t cap, const char *msg) {
    if (buf != nullptr && cap > 0) {
        std::snprintf(buf, (size_t)cap, "%s", msg);
    }
}

// Port of umsg_parse_format(): the arg-type table php caches per formatter.
void *phprs_msgfmt_types(void *mfp, char *errbuf, int32_t errcap,
                         UErrorCode *status) {
    icu::MessageFormat *mf = reinterpret_cast<icu::MessageFormat *>(mfp);
    MsgTypes *t = new MsgTypes();
    if (!mf->usesNamedArguments()) {
        int32_t n = 0;
        const icu::Formattable::Type *types =
            icu::MessageFormatAdapter::phpGetArgTypeList(*mf, n);
        for (int32_t i = 0; i < n; i++) {
            t->by_index[i] = (int32_t)types[i];
        }
        return t;
    }
    const icu::MessagePattern mp =
        icu::MessageFormatAdapter::phpGetMessagePattern(mf);
    int32_t parts_count = mp.countParts();
    for (int32_t i = 0; i < parts_count - 2 && U_SUCCESS(*status); i++) {
        icu::MessagePattern::Part p = mp.getPart(i);
        if (p.getType() != UMSGPAT_PART_TYPE_ARG_START) {
            continue;
        }
        icu::MessagePattern::Part name_part = mp.getPart(++i);
        int32_t argType;
        int32_t *stored = nullptr;
        if (name_part.getType() == UMSGPAT_PART_TYPE_ARG_NAME) {
            icu::UnicodeString argName = mp.getSubstring(name_part);
            std::u16string key(argName.getBuffer(), (size_t)argName.length());
            auto it = t->by_name.find(key);
            if (it == t->by_name.end()) {
                it = t->by_name
                         .insert({key, (int32_t)icu::Formattable::kObject})
                         .first;
            }
            stored = &it->second;
        } else if (name_part.getType() == UMSGPAT_PART_TYPE_ARG_NUMBER) {
            int32_t argNumber = name_part.getValue();
            if (argNumber < 0) {
                *status = U_INVALID_FORMAT_ERROR;
                set_errmsg(errbuf, errcap, "Found part with negative number");
                continue;
            }
            auto it = t->by_index.find(argNumber);
            if (it == t->by_index.end()) {
                it = t->by_index
                         .insert({argNumber, (int32_t)icu::Formattable::kObject})
                         .first;
            }
            stored = &it->second;
        } else {
            *status = U_INVALID_FORMAT_ERROR;
            set_errmsg(errbuf, errcap, "Invalid part type encountered");
            continue;
        }
        UMessagePatternArgType at = p.getArgType();
        if (at == UMSGPAT_ARG_TYPE_NONE) {
            argType = icu::Formattable::kString;
        } else if (at == UMSGPAT_ARG_TYPE_SIMPLE) {
            icu::MessagePattern::Part type_part = mp.getPart(++i);
            if (type_part.getType() != UMSGPAT_PART_TYPE_ARG_TYPE) {
                *status = U_PARSE_ERROR;
                set_errmsg(errbuf, errcap,
                           "Expected UMSGPAT_PART_TYPE_ARG_TYPE part following "
                           "UMSGPAT_ARG_TYPE_SIMPLE part");
                continue;
            }
            icu::UnicodeString typeString = mp.getSubstring(type_part);
            if (typeString == UnicodeString(u"number")) {
                icu::MessagePattern::Part style_part = mp.getPart(i + 1);
                if (style_part.getType() == UMSGPAT_PART_TYPE_ARG_STYLE &&
                    mp.getSubstring(style_part) == UnicodeString(u"integer")) {
                    argType = icu::Formattable::kInt64;
                } else {
                    argType = icu::Formattable::kDouble;
                }
            } else if (typeString == UnicodeString(u"date") ||
                       typeString == UnicodeString(u"time")) {
                argType = icu::Formattable::kDate;
            } else if (typeString == UnicodeString(u"spellout") ||
                       typeString == UnicodeString(u"ordinal") ||
                       typeString == UnicodeString(u"duration")) {
                argType = icu::Formattable::kDouble;
            } else {
                // a simple type we know nothing about: php leaves the type
                // uninitialized here; string is what ICU would use
                argType = icu::Formattable::kString;
            }
        } else if (at == UMSGPAT_ARG_TYPE_PLURAL ||
                   at == UMSGPAT_ARG_TYPE_CHOICE ||
                   at == UMSGPAT_ARG_TYPE_SELECTORDINAL) {
            argType = icu::Formattable::kDouble;
        } else {
            argType = icu::Formattable::kString;
        }
        if (*stored != (int32_t)icu::Formattable::kObject &&
            *stored != argType) {
            *status = U_ARGUMENT_TYPE_MISMATCH;
            set_errmsg(errbuf, errcap,
                       "Inconsistent types declared for an argument");
            continue;
        }
        *stored = argType;
    }
    if (U_FAILURE(*status)) {
        delete t;
        return nullptr;
    }
    return t;
}

int32_t phprs_msgfmt_type_index(void *tp, int32_t index) {
    MsgTypes *t = reinterpret_cast<MsgTypes *>(tp);
    auto it = t->by_index.find(index);
    return it == t->by_index.end() ? -1 : it->second;
}

int32_t phprs_msgfmt_type_name(void *tp, const UChar *name, int32_t len) {
    MsgTypes *t = reinterpret_cast<MsgTypes *>(tp);
    std::u16string key((const char16_t *)name, (size_t)len);
    auto it = t->by_name.find(key);
    return it == t->by_name.end() ? -1 : it->second;
}

void phprs_msgfmt_types_free(void *tp) {
    delete reinterpret_cast<MsgTypes *>(tp);
}

// umsg_set_timezone(): put date.timezone on every cached DateFormat subformat,
// including date/time arguments nested inside plural/select/choice/selectordinal
// and date skeletons.
void phprs_msgfmt_set_timezone(void *mfp, const UChar *id, int32_t len,
                               UErrorCode *status) {
    icu::MessageFormat *mf = reinterpret_cast<icu::MessageFormat *>(mfp);
    if (!icu::MessageFormatAdapter::phpHasDateFormat(mf)) {
        return;
    }
    std::unique_ptr<TimeZone> tz(TimeZone::createTimeZone(UnicodeString(id, len)));
    if (!tz) {
        *status = U_MEMORY_ALLOCATION_ERROR;
        return;
    }
    if (*tz == TimeZone::getUnknown()) {
        *status = U_ILLEGAL_ARGUMENT_ERROR;
        return;
    }
    icu::MessageFormatAdapter::phpSetTimeZone(mf, *tz);
}

int32_t phprs_msgfmt_format(void *mfp, const phprs_msgarg *args, int32_t n,
                            UChar *out, int32_t cap, UErrorCode *status) {
    icu::MessageFormat *mf = reinterpret_cast<icu::MessageFormat *>(mfp);
    std::vector<icu::Formattable> fargs((size_t)(n > 0 ? n : 0));
    std::vector<UnicodeString> names((size_t)(n > 0 ? n : 0));
    for (int32_t i = 0; i < n; i++) {
        const phprs_msgarg &a = args[i];
        names[(size_t)i].setTo(a.name, a.name_len);
        switch (a.kind) {
        case 0:
            fargs[i].setString(UnicodeString(a.str, a.str_len));
            break;
        case 1:
            fargs[i].setDouble(a.dbl);
            break;
        case 2:
            fargs[i].setLong((int32_t)a.i64);
            break;
        case 3:
            fargs[i].setInt64(a.i64);
            break;
        case 4:
            fargs[i].setDate(a.dbl);
            break;
        default:
            break;
        }
    }
    UnicodeString result;
    mf->format(names.empty() ? nullptr : &names[0],
               fargs.empty() ? nullptr : &fargs[0], n, result, *status);
    if (U_FAILURE(*status)) {
        return 0;
    }
    return copy_u(result, out, cap);
}

struct MsgVals {
    phprs_msgval *vals = nullptr;
    int32_t count = 0;
    std::vector<UnicodeString> strs;
    icu::Formattable *fargs = nullptr;
};

void phprs_msgfmt_parse_free(void *h) {
    if (h == nullptr) {
        return;
    }
    MsgVals *v = reinterpret_cast<MsgVals *>(h);
    delete[] v->fargs;
    delete[] v->vals;
    delete v;
}

// umsg_parse_helper(): the Formattable array as tagged values.
void *phprs_msgfmt_parse(void *mfp, const UChar *src, int32_t len,
                         int32_t *count, UErrorCode *status) {
    icu::MessageFormat *mf = reinterpret_cast<icu::MessageFormat *>(mfp);
    UnicodeString source(src, len);
    int32_t n = 0;
    icu::Formattable *fargs = mf->parse(source, n, *status);
    if (U_FAILURE(*status) || fargs == nullptr) {
        delete[] fargs;
        return nullptr;
    }
    MsgVals *v = new MsgVals();
    v->fargs = fargs;
    v->count = n;
    v->vals = new phprs_msgval[(size_t)(n > 0 ? n : 0)]();
    v->strs.resize((size_t)(n > 0 ? n : 0));
    for (int32_t i = 0; i < n; i++) {
        phprs_msgval &o = v->vals[i];
        switch (fargs[i].getType()) {
        case icu::Formattable::kDate:
            o.kind = 0;
            o.dbl = fargs[i].getDate();
            break;
        case icu::Formattable::kDouble:
            o.kind = 1;
            o.dbl = fargs[i].getDouble();
            break;
        case icu::Formattable::kLong:
            o.kind = 2;
            o.i64 = fargs[i].getLong();
            break;
        case icu::Formattable::kInt64:
            o.kind = 3;
            o.i64 = fargs[i].getInt64();
            break;
        case icu::Formattable::kString:
            v->strs[(size_t)i] = fargs[i].getString();
            o.kind = 4;
            o.str = v->strs[(size_t)i].getBuffer();
            o.str_len = v->strs[(size_t)i].length();
            break;
        default:
            *status = U_ILLEGAL_ARGUMENT_ERROR;
            break;
        }
        if (U_FAILURE(*status)) {
            phprs_msgfmt_parse_free(v);
            return nullptr;
        }
    }
    *count = n;
    return v;
}

int32_t phprs_msgfmt_val_kind(void *h, int32_t i) {
    return reinterpret_cast<MsgVals *>(h)->vals[i].kind;
}

double phprs_msgfmt_val_double(void *h, int32_t i) {
    return reinterpret_cast<MsgVals *>(h)->vals[i].dbl;
}

int64_t phprs_msgfmt_val_i64(void *h, int32_t i) {
    return reinterpret_cast<MsgVals *>(h)->vals[i].i64;
}

int32_t phprs_msgfmt_val_str(void *h, int32_t i, UChar *out, int32_t cap) {
    MsgVals *v = reinterpret_cast<MsgVals *>(h);
    return copy_u(v->strs[(size_t)i], out, cap);
}

int32_t phprs_tz_iana_id(const UChar *id, int32_t len, UChar *out, int32_t cap,
                         UErrorCode *status) {
    UnicodeString result;
#if U_ICU_VERSION_MAJOR_NUM >= 74
    TimeZone::getIanaID(UnicodeString(id, len), result, *status);
#else
    // ICU < 74 has no getIanaID; the CLDR id is already IANA-shaped.
    result = UnicodeString(id, len);
#endif
    return copy_u(result, out, cap);
}

// BreakIterator::getLocale().getName(): ubrk_getLocaleByType returns the
// cached id, which spells the root locale "root"; getName() is "".
int32_t phprs_biter_get_locale(const void *bi, int32_t type, char *out,
                               int32_t cap, UErrorCode *status) {
    const icu::BreakIterator *b = static_cast<const icu::BreakIterator *>(bi);
    const icu::Locale loc = b->getLocale((ULocDataLocaleType)type, *status);
    return copy_c(loc.getName(), out, cap);
}

// RuleBasedBreakIterator::getRules() has no C entry point (ubrk_getRules was
// retired); the rules text only lives in the C++ object. `UBreakIterator` is
// the opaque C struct, so cast through the C++ base class.
int32_t phprs_rbbi_get_rules(const void *bi, UChar *out, int32_t cap) {
    if (bi == nullptr) {
        return 0;
    }
    const icu::RuleBasedBreakIterator *rbbi = dynamic_cast<const icu::RuleBasedBreakIterator *>(
        static_cast<const icu::BreakIterator *>(bi));
    if (rbbi == nullptr) {
        return 0;
    }
    return copy_u(rbbi->getRules(), out, cap);
}

int32_t phprs_locale_is_bogus(const char *locale) {
    if (locale == nullptr) {
        return 1;
    }
    return icu::Locale::createFromName(locale).isBogus() ? 1 : 0;
}

} // extern "C"
