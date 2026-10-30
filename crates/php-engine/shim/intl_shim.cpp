// C++ trampolines for the ICU entry points ext/intl reaches only through the
// C++ API. php-src's intl is C++ (TimeZone, MessageFormat); the C surface has
// no equivalent for these, so call the same classes the reference calls.
#include <unicode/datefmt.h>
#include <unicode/timezone.h>
#include <unicode/locid.h>
#include <unicode/ustring.h>

#include <cstring>
#include <memory>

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

extern "C" {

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

int32_t phprs_tz_display_name(const UChar *id, int32_t len, int32_t daylight,
                              int32_t type, const char *locale, UChar *out,
                              int32_t cap) {
    std::unique_ptr<TimeZone> tz(TimeZone::createTimeZone(UnicodeString(id, len)));
    UnicodeString result;
    tz->getDisplayName(daylight != 0, (TimeZone::EDisplayType)type,
                       Locale::createFromName(locale), result);
    return copy_u(result, out, cap);
}

int32_t phprs_tz_use_daylight_time(const UChar *id, int32_t len) {
    std::unique_ptr<TimeZone> tz(TimeZone::createTimeZone(UnicodeString(id, len)));
    return tz->useDaylightTime() ? 1 : 0;
}

int32_t phprs_tz_has_same_rules(const UChar *a, int32_t alen, const UChar *b,
                                int32_t blen) {
    std::unique_ptr<TimeZone> ta(TimeZone::createTimeZone(UnicodeString(a, alen)));
    std::unique_ptr<TimeZone> tb(TimeZone::createTimeZone(UnicodeString(b, blen)));
    return ta->hasSameRules(*tb) ? 1 : 0;
}

int32_t phprs_tz_equals(const UChar *a, int32_t alen, const UChar *b, int32_t blen) {
    std::unique_ptr<TimeZone> ta(TimeZone::createTimeZone(UnicodeString(a, alen)));
    std::unique_ptr<TimeZone> tb(TimeZone::createTimeZone(UnicodeString(b, blen)));
    return (*ta == *tb) ? 1 : 0;
}

// udat.h has no setter for the time zone; php-src calls
// DateFormat::adoptTimeZone() directly.
void phprs_udat_set_time_zone(UDateFormat *fmt, const UChar *id, int32_t len) {
    icu::DateFormat *df = reinterpret_cast<icu::DateFormat *>(fmt);
    df->adoptTimeZone(icu::TimeZone::createTimeZone(UnicodeString(id, len)));
}

int32_t phprs_tz_iana_id(const UChar *id, int32_t len, UChar *out, int32_t cap,
                         UErrorCode *status) {
    UnicodeString result;
    TimeZone::getIanaID(UnicodeString(id, len), result, *status);
    return copy_u(result, out, cap);
}

} // extern "C"
