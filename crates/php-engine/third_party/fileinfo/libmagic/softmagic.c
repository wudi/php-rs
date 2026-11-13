/*
 * Copyright (c) Ian F. Darwin 1986-1995.
 * Software written by Ian F. Darwin and others;
 * maintained 1995-present by Christos Zoulas and others.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice immediately at the beginning of the file, without modification,
 *    this list of conditions, and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED. IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE FOR
 * ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */
/*
 * softmagic - interpret variable magic from MAGIC
 */

#include "file.h"

#ifndef	lint
FILE_RCSID("@(#)$File: softmagic.c,v 1.349 2024/11/10 18:33:17 christos Exp $")
#endif	/* lint */

#include "magic.h"
#include <assert.h>
#include <string.h>
#include <ctype.h>
#include <stdlib.h>
#include <limits.h>
#include <stddef.h>
#include <time.h>

extern int php_rs_magic_match_named(struct magic_set *, struct magic *,
    const struct buffer *, uint32_t, size_t, int, int, int, uint16_t *,
    uint16_t *, int *, int *, int *, int *, int *);
file_private int mget(struct magic_set *, struct magic *, const struct buffer *,
    const unsigned char *, size_t,
    size_t, unsigned int, int, int, int, uint16_t *,
    uint16_t *, int *, int *, int *, int *, int *);
file_private void mdebug(uint32_t, const char *, size_t);
file_private int mconvert(struct magic_set *, struct magic *, int);

extern int php_rs_magic_der_match(const unsigned char *, size_t,
    const unsigned char *, unsigned char *);

#define OFFSET_OOB(n, o, i)	((n) < CAST(uint32_t, (o)) || (i) > ((n) - (o)))
struct mlist *
php_rs_magic_groups(struct magic_set *ms, int named)
{
	return ms->mlist[named != 0];
}

extern int php_rs_magic_match_indirect(struct magic_set *, const struct buffer *,
    int, uint16_t *, uint16_t *, int *, int *, int *);

#if defined(FILE_FMTDEBUG) && defined(HAVE_FMTCHECK)
#define F(a, b, c) file_fmtcheck((a), (b), (c), __FILE__, __LINE__)

file_private const char * __attribute__((__format_arg__(3)))
file_fmtcheck(struct magic_set *ms, const char *desc, const char *def,
	const char *file, size_t line)
{
	const char *ptr;

	if (strchr(desc, '%') == NULL)
		return desc;

	ptr = fmtcheck(desc, def);
	if (ptr == def)
		file_magerror(ms,
		    "%s, %" SIZE_T_FORMAT "u: format `%s' does not match"
		    " with `%s'", file, line, desc, def);
	return ptr;
}
#elif defined(HAVE_FMTCHECK)
#define F(a, b, c) fmtcheck((b), (c))
#else
#define F(a, b, c) ((b))
#endif

/* Keep the C layout and value-access operations at the evaluator boundary. */
_Static_assert(sizeof(struct magic) == 432, "v19 rule size");
_Static_assert(offsetof(struct magic, desc) == 160, "v19 description offset");
_Static_assert(offsetof(struct magic, _u) == 24, "v19 operand offset");

void
php_rs_magic_rule_line(struct magic_set *ms, const struct magic *m)
{
	ms->line = m->lineno;
}

void
php_rs_magic_offset_fields(struct magic_set *ms, uint32_t **current,
    uint32_t **end)
{
	*current = &ms->offset;
	*end = &ms->eoffset;
}

void
php_rs_magic_offset_error(struct magic_set *ms, size_t base, unsigned int level)
{
	file_magerror(ms, "non zero offset %" SIZE_T_FORMAT "u at level %u",
	    base, level);
}

void
php_rs_magic_offset_debug(struct magic_set *ms, const struct buffer *view,
    const struct buffer *source, int32_t offset, unsigned int level)
{
	if ((ms->flags & MAGIC_DEBUG) != 0)
		fprintf(stderr, "bb=[%p,%" SIZE_T_FORMAT "u,%"
		    SIZE_T_FORMAT "u], %d [b=%p,%"
		    SIZE_T_FORMAT "u,%" SIZE_T_FORMAT "u], [o=%#x, c=%d]\n",
		    view->fbuf, view->flen, view->elen, ms->offset, source->fbuf,
		    source->flen, source->elen, offset, level);
}

int
php_rs_magic_read_rule(struct magic_set *ms, struct magic *m,
    const struct buffer *b, const struct buffer *view, size_t offset,
    unsigned int level, int mode, int text, int flip, uint16_t *indirect,
    uint16_t *named, int *printed, int *separator, int *firstline,
    int *result, int *found)
{
	return mget(ms, m, b, view->fbuf, view->flen, offset, level, mode, text,
	    flip, indirect, named, printed, separator, firstline, result, found);
}

struct level_info *
php_rs_magic_level(struct magic_set *ms, unsigned int level)
{
	return &ms->c.li[level];
}

extern int php_rs_magic_continuation_offset(const struct magic *, size_t,
    size_t, uint32_t, unsigned char *, const unsigned char *, size_t,
    size_t, size_t, int32_t *, int32_t *);

int
php_rs_magic_rule_end(struct magic_set *ms, struct magic *m,
    const struct buffer *view, size_t offset, unsigned int level)
{
	int32_t *previous = m->cont_level == 0 ? NULL :
	    &ms->c.li[m->cont_level - 1].off;
	return php_rs_magic_continuation_offset(m, view->flen, offset, ms->offset,
	    ms->ms_value.us, RCAST(const unsigned char *, ms->search.s),
	    ms->search.s_len, ms->search.offset, ms->search.rm_len,
	    previous, &ms->c.li[level].off);
}

int
php_rs_magic_check_format(const char *fmt)
{
	pcre_cache_entry *pce;
	int rv = -1;
	zend_string *pattern;

	if (strchr(fmt, '%') == NULL)
		return 0;

	pattern = ZSTR_INIT_LITERAL("~%[-0-9\\.]*s~", 0);
	if ((pce = pcre_get_compiled_regex_cache_ex(pattern, 0)) == NULL) {
		rv = -1;
	} else {
		pcre2_code *re = php_pcre_pce_re(pce);
		pcre2_match_data *match_data = php_pcre_create_match_data(0, re);
		if (match_data) {
			rv = pcre2_match(re, (PCRE2_SPTR)fmt, strlen(fmt), 0, 0, match_data, php_pcre_mctx()) > 0;
			php_pcre_free_match_data(match_data);
		}
	}
	zend_string_release_ex(pattern, 0);
	return rv;
}

#if !defined(HAVE_STRNDUP) || defined(__aiws__) || defined(_AIX)
# if defined(__aiws__) || defined(_AIX)
#  define strndup aix_strndup	/* aix is broken */
# endif
char *strndup(const char *, size_t);

char *
strndup(const char *str, size_t n)
{
	size_t len;
	char *copy;

	for (len = 0; len < n && str[len]; len++)
		continue;
	if ((copy = CAST(char *, emalloc(len + 1))) == NULL)
		return NULL;
	(void)memcpy(copy, str, len);
	copy[len] = '\0';
	return copy;
}
#endif /* HAVE_STRNDUP */

int
php_rs_magic_is_executable(const struct magic_set *ms)
{
	return (ms->mode & 0111) != 0;
}

void
php_rs_magic_description_error(struct magic_set *ms, uint8_t kind)
{
	file_magerror(ms, "invalid m->type (%d) in mprint()", kind);
}

extern uint8_t php_rs_magic_flip_type(uint8_t, int);
extern int php_rs_magic_convert(unsigned char *, uint8_t, uint64_t, uint32_t,
    uint8_t, int);

file_private int
mconvert(struct magic_set *ms, struct magic *m, int flip)
{
	int status = php_rs_magic_convert(ms->ms_value.us, m->type, m->num_mask,
	    m->str_flags, m->mask_op, flip);
	switch (status) {
	case -1:
		file_magerror(ms, "zerodivide in mconvert()");
		return 0;
	case -2:
		(void)file_pstring_length_size(ms, m);
		return 0;
	case -3:
		file_magerror(ms, "invalid type %d in mconvert()", m->type);
		return 0;
	default:
		return status;
	}
}

file_private void
mdebug(uint32_t offset, const char *str, size_t len)
{
	(void) fprintf(stderr, "mget/%" SIZE_T_FORMAT "u @%d: ", len, offset);
	file_showstr(stderr, str, len);
	(void) fputc('\n', stderr);
	(void) fputc('\n', stderr);
}

extern void php_rs_magic_copy_input(struct magic_search *, unsigned char *,
    uint8_t, int, const unsigned char *, size_t, uint32_t, uint32_t, uint32_t,
    size_t);

extern int php_rs_magic_indirect_offset(const unsigned char *, size_t,
    const unsigned char *, uint32_t, uint8_t, uint8_t, int32_t, uint8_t,
    uint32_t *);

int
php_rs_magic_enter_named(struct magic_set *ms, struct cont *saved,
    uint32_t *end_offset)
{
	size_t len = ms->c.len * sizeof(*ms->c.li);
	struct level_info *copy = emalloc(len);
	if (copy == NULL) {
		file_error(ms, errno, "can't allocate continuation");
		return -1;
	}
	memcpy(copy, ms->c.li, len);
	*saved = ms->c;
	ms->c.li = copy;
	*end_offset = ms->eoffset;
	return 0;
}

void
php_rs_magic_leave_named(struct magic_set *ms, const struct cont *saved,
    uint32_t offset, uint32_t end_offset, int matched)
{
	ms->ms_value.q = matched;
	efree(ms->c.li);
	ms->c = *saved;
	ms->offset = offset;
	ms->eoffset = end_offset;
}

void
php_rs_magic_missing_name(struct magic_set *ms, const unsigned char *name,
    int length)
{
	char terminated[MAXstring + 1];
	memcpy(terminated, name, length);
	terminated[length] = '\0';
	file_error(ms, 0, "cannot find entry `%s'", terminated);
}

file_private int
mget(struct magic_set *ms, struct magic *m, const struct buffer *b,
    const unsigned char *s, size_t nbytes, size_t o, unsigned int cont_level,
    int mode, int text, int flip, uint16_t *indir_count, uint16_t *name_count,
    int *printed_something, int *need_separator, int *firstline, int *returnval,
    int *found_match)
{
	uint32_t offset = ms->offset;
	struct buffer bb;
	file_pushbuf_t *pb;
	int rv;
	char *rbuf;
	union VALUETYPE *p = &ms->ms_value;

	if (*indir_count >= ms->indir_max) {
		file_error(ms, 0, "indirect count (%hu) exceeded",
		    *indir_count);
		return -1;
	}

	if (*name_count >= ms->name_max) {
		file_error(ms, 0, "name use count (%hu) exceeded",
		    *name_count);
		return -1;
	}


	php_rs_magic_copy_input(&ms->search, p->us, m->type, m->flag & INDIR,
	    s, CAST(uint32_t, nbytes), CAST(uint32_t, offset + o),
	    m->str_range, m->str_flags, ms->regex_max);

	if ((ms->flags & MAGIC_DEBUG) != 0) {
		fprintf(stderr, "mget(type=%d, flag=%#x, offset=%u, o=%"
		    SIZE_T_FORMAT "u, " "nbytes=%" SIZE_T_FORMAT
		    "u, il=%hu, nc=%hu)\n",
		    m->type, m->flag, offset, o, nbytes,
		    *indir_count, *name_count);
		mdebug(offset, RCAST(char *, RCAST(void *, p)),
		    sizeof(union VALUETYPE));
#ifndef COMPILE_ONLY
		file_mdump(m);
#endif
	}

	if (m->flag & INDIR) {
		int in_type = php_rs_magic_flip_type(m->in_type, flip);

		if (!php_rs_magic_indirect_offset(s, nbytes, p->us, offset,
		    CAST(uint8_t, in_type), m->in_op, m->in_offset, m->vallen,
		    &offset)) {
			if ((ms->flags & MAGIC_DEBUG) != 0)
				fprintf(stderr, "invalid indirect offset (type=%d)\n",
				    in_type);
			return 0;
		}

		if (m->flag & INDIROFFADD) {
			if (cont_level == 0) {
				if ((ms->flags & MAGIC_DEBUG) != 0)
					fprintf(stderr,
					    "indirect *zero* cont_level\n");
				return 0;
			}
			offset += ms->c.li[cont_level - 1].off;
			if (offset == 0) {
				if ((ms->flags & MAGIC_DEBUG) != 0)
					fprintf(stderr,
					    "indirect *zero* offset\n");
				return 0;
			}
			if ((ms->flags & MAGIC_DEBUG) != 0)
				fprintf(stderr, "indirect +offs=%u\n", offset);
		}
		php_rs_magic_copy_input(&ms->search, p->us, m->type, 0,
		    s, nbytes, offset, m->str_range, m->str_flags, ms->regex_max);
		ms->offset = offset;

		if ((ms->flags & MAGIC_DEBUG) != 0) {
			mdebug(offset, RCAST(char *, RCAST(void *, p)),
			    sizeof(union VALUETYPE));
#ifndef COMPILE_ONLY
			file_mdump(m);
#endif
		}
	}

	/* Verify we have enough data to match magic type */
	switch (m->type) {
	case FILE_BYTE:
		if (OFFSET_OOB(nbytes, offset, 1))
			return 0;
		break;

	case FILE_SHORT:
	case FILE_BESHORT:
	case FILE_LESHORT:
		if (OFFSET_OOB(nbytes, offset, 2))
			return 0;
		break;

	case FILE_LONG:
	case FILE_BELONG:
	case FILE_LELONG:
	case FILE_MELONG:
	case FILE_DATE:
	case FILE_BEDATE:
	case FILE_LEDATE:
	case FILE_MEDATE:
	case FILE_LDATE:
	case FILE_BELDATE:
	case FILE_LELDATE:
	case FILE_MELDATE:
	case FILE_FLOAT:
	case FILE_BEFLOAT:
	case FILE_LEFLOAT:
		if (OFFSET_OOB(nbytes, offset, 4))
			return 0;
		break;

	case FILE_DOUBLE:
	case FILE_BEDOUBLE:
	case FILE_LEDOUBLE:
		if (OFFSET_OOB(nbytes, offset, 8))
			return 0;
		break;

	case FILE_GUID:
		if (OFFSET_OOB(nbytes, offset, 16))
			return 0;
		break;

	case FILE_STRING:
	case FILE_PSTRING:
	case FILE_SEARCH:
	case FILE_OCTAL:
		if (OFFSET_OOB(nbytes, offset, m->vallen))
			return 0;
		break;

	case FILE_REGEX:
		if (nbytes < offset)
			return 0;
		break;

	case FILE_INDIRECT:
		if (m->str_flags & INDIRECT_RELATIVE)
			offset += CAST(uint32_t, o);
		if (offset == 0)
			return 0;

		if (nbytes < offset)
			return 0;

		if ((pb = file_push_buffer(ms)) == NULL)
			return -1;

		(*indir_count)++;
		bb = *b;
		bb.fbuf = s + offset;
		bb.flen = nbytes - offset;
		bb.ebuf = NULL;
		bb.elen = 0;
		rv = php_rs_magic_match_indirect(ms, &bb, text, indir_count,
		    name_count, printed_something, need_separator, firstline);
		buffer_fini(&bb);

		if ((ms->flags & MAGIC_DEBUG) != 0)
			fprintf(stderr, "indirect @offs=%u[%d]\n", offset, rv);

		rbuf = file_pop_buffer(ms, pb);
		if (rbuf == NULL && ms->event_flags & EVENT_HAD_ERR)
			return -1;

		if (rv == 1) {
			if ((ms->flags & MAGIC_NODESC) == 0 &&
			    file_printf(ms, F(ms, m->desc, "%u"), offset) == -1)
			{
				if (rbuf) efree(rbuf);
				return -1;
			}
			if (file_printf(ms, "%s", rbuf) == -1) {
				if (rbuf) efree(rbuf);
				return -1;
			}
		}
		if (rbuf) efree(rbuf);
		return rv;

	case FILE_USE:
		if (nbytes < offset)
			return 0;
		return php_rs_magic_match_named(ms, m, b, offset, o, mode, text,
		    flip, indir_count, name_count, printed_something, need_separator,
		    firstline, returnval, found_match);

	case FILE_NAME:
		if (ms->flags & MAGIC_NODESC)
			return 1;
		if (file_printf(ms, "%s", m->desc) == -1)
			return -1;
		return 1;
	case FILE_DER:
	case FILE_DEFAULT:	/* nothing to check */
	case FILE_CLEAR:
	default:
		break;
	}
	if (!mconvert(ms, m, flip))
		return 0;
	return 1;
}

void
php_rs_magic_check_fields(struct magic_set *ms, unsigned char **value,
    struct magic_search **search)
{
	*value = ms->ms_value.us;
	*search = &ms->search;
}

int
php_rs_magic_regex_check(struct magic_set *ms, struct magic *m,
    size_t *start, size_t *length)
{
	int v = 0;
	zend_string *pattern;
	uint32_t options = 0;
	pcre_cache_entry *pce;

	options |= PCRE2_MULTILINE;

	if (m->str_flags & STRING_IGNORE_CASE) {
		options |= PCRE2_CASELESS;
	}

	pattern = convert_libmagic_pattern((char *)m->value.s, m->vallen, options);

	if ((pce = pcre_get_compiled_regex_cache(pattern)) == NULL) {
		zend_string_release(pattern);
		return -1;
	} else {
		/* pce now contains the compiled regex */
		zval retval;
		zval subpats;
		zend_string *haystack;

		ZVAL_NULL(&retval);
		ZVAL_NULL(&subpats);

		/* Cut the search len from haystack, equals to REG_STARTEND */
		haystack = zend_string_init(ms->search.s, ms->search.s_len, 0);

		/* match v = 0, no match v = 1 */
		php_pcre_match_impl(pce, haystack, &retval, &subpats, 0, PREG_OFFSET_CAPTURE, 0);
		/* Free haystack */
		zend_string_release(haystack);

		if (Z_LVAL(retval) < 0) {
			zval_ptr_dtor(&subpats);
			zend_string_release(pattern);
			return -1;
		} else if ((Z_LVAL(retval) > 0) && (Z_TYPE(subpats) == IS_ARRAY)) {
			/* Need to fetch global match which equals pmatch[0] */
			zval *pzval;
			HashTable *ht = Z_ARRVAL(subpats);
			if ((pzval = zend_hash_index_find(ht, 0)) != NULL && Z_TYPE_P(pzval) == IS_ARRAY) {
				/* If everything goes according to the master plan
				   tmpcopy now contains two elements:
				   0 = the match
				   1 = starting position of the match */
				zval *match, *offset;
				if ((match = zend_hash_index_find(Z_ARRVAL_P(pzval), 0)) &&
						(offset = zend_hash_index_find(Z_ARRVAL_P(pzval), 1))) {
					if (Z_TYPE_P(match) != IS_STRING && Z_TYPE_P(offset) != IS_LONG) {
						goto error_out;
					}
					*start = Z_LVAL_P(offset);
					*length = Z_STRLEN_P(match);
					v = 0;
				} else {
					goto error_out;
				}
			} else {
error_out:
				zval_ptr_dtor(&subpats);
				zend_string_release(pattern);
				return -1;
			}
		} else {
			v = 1;
		}
		zval_ptr_dtor(&subpats);
		zend_string_release(pattern);
	}
	return v;
}

void
php_rs_magic_check_error(struct magic_set *ms, struct magic *m, int reason)
{
	switch (reason) {
	case 1:
		file_magerror(ms, "cannot happen with float: invalid relation `%c'", m->reln);
		break;
	case 2:
		file_magerror(ms, "cannot happen with double: invalid relation `%c'", m->reln);
		break;
	case 3:
		file_magerror(ms, "cannot happen: invalid relation `%c'", m->reln);
		break;
	default:
		file_magerror(ms, "invalid type %d in magiccheck()", m->type);
		break;
	}
}

void
php_rs_magic_check_debug(struct magic_set *ms, struct magic *m,
    uint64_t v, uint64_t l, int matched)
{
	if ((ms->flags & MAGIC_DEBUG) != 0) {
		switch (m->reln) {
		case 'x':
			(void) fprintf(stderr, "%" INT64_T_FORMAT
			    "u == *any* = 1", CAST(unsigned long long, v));
			break;

		case '!':
			(void) fprintf(stderr, "%" INT64_T_FORMAT "u != %"
			    INT64_T_FORMAT "u = %d",
			    CAST(unsigned long long, v),
			    CAST(unsigned long long, l), matched);
			break;

		case '=':
			(void) fprintf(stderr, "%" INT64_T_FORMAT "u == %"
			    INT64_T_FORMAT "u = %d",
			    CAST(unsigned long long, v),
			    CAST(unsigned long long, l), matched);
			break;

		case '>':
			if (m->flag & UNSIGNED) {
				(void) fprintf(stderr, "%" INT64_T_FORMAT
					    "u > %" INT64_T_FORMAT "u = %d",
					    CAST(unsigned long long, v),
					    CAST(unsigned long long, l), matched);
			} else {
				(void) fprintf(stderr, "%" INT64_T_FORMAT
					    "d > %" INT64_T_FORMAT "d = %d",
					    CAST(long long, v),
					    CAST(long long, l), matched);
			}
			break;

		case '<':
			if (m->flag & UNSIGNED) {
				(void) fprintf(stderr, "%" INT64_T_FORMAT
					    "u < %" INT64_T_FORMAT "u = %d",
					    CAST(unsigned long long, v),
					    CAST(unsigned long long, l), matched);
			} else {
				(void) fprintf(stderr, "%" INT64_T_FORMAT
					    "d < %" INT64_T_FORMAT "d = %d",
					     CAST(long long, v),
					     CAST(long long, l), matched);
			}
			break;

		case '&':
			(void) fprintf(stderr, "((%" INT64_T_FORMAT "x & %"
			    INT64_T_FORMAT "x) == %" INT64_T_FORMAT
			    "x) = %d", CAST(unsigned long long, v),
			    CAST(unsigned long long, l),
			    CAST(unsigned long long, l),
			    matched);
			break;

		case '^':
			(void) fprintf(stderr, "((%" INT64_T_FORMAT "x & %"
			    INT64_T_FORMAT "x) != %" INT64_T_FORMAT
			    "x) = %d", CAST(unsigned long long, v),
			    CAST(unsigned long long, l),
			    CAST(unsigned long long, l), matched);
			break;
		}
		(void) fprintf(stderr, " strength=%zu\n",
		    file_magic_strength(m, 1));
	}

}

void
php_rs_magic_der_debug(void)
{
	(void)fprintf(stderr, "EOF comparing DER entries\n");
}
