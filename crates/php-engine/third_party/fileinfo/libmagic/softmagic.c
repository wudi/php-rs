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

void
php_rs_magic_conversion_error(struct magic_set *ms, struct magic *m, int status)
{
	switch (status) {
	case -1:
		file_magerror(ms, "zerodivide in mconvert()");
		break;
	case -2:
		(void)file_pstring_length_size(ms, m);
		break;
	case -3:
		file_magerror(ms, "invalid type %d in mconvert()", m->type);
		break;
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

void
php_rs_magic_rule_limits(struct magic_set *ms, uint16_t *indirect,
    uint16_t *named, size_t *regex)
{
	*indirect = ms->indir_max;
	*named = ms->name_max;
	*regex = ms->regex_max;
}

int
php_rs_magic_has_error(struct magic_set *ms)
{
	return (ms->event_flags & EVENT_HAD_ERR) != 0;
}

void
php_rs_magic_read_dump(struct magic_set *ms, struct magic *m, uint32_t offset)
{
	mdebug(offset, RCAST(char *, ms->ms_value.us), sizeof(union VALUETYPE));
#ifndef COMPILE_ONLY
	file_mdump(m);
#endif
}

void
php_rs_magic_read_debug(struct magic_set *ms, struct magic *m, uint32_t offset,
    size_t base, size_t len, uint16_t indirect, uint16_t named)
{
	fprintf(stderr, "mget(type=%d, flag=%#x, offset=%u, o=%"
	    SIZE_T_FORMAT "u, nbytes=%" SIZE_T_FORMAT "u, il=%hu, nc=%hu)\n",
	    m->type, m->flag, offset, base, len, indirect, named);
	php_rs_magic_read_dump(ms, m, offset);
}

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

void
php_rs_magic_check_fields(struct magic_set *ms, unsigned char **value,
    struct magic_search **search)
{
	*value = ms->ms_value.us;
	*search = &ms->search;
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
