/* Standalone POSIX build; keep PHP's bundled glob, not the system glob. */
#pragma once
#ifdef __APPLE__
#define HAVE_ISSETUGID 1
#else
#define HAVE_REALLOCARRAY 1
#endif
