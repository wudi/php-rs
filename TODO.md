# Compatibility roadmap

The pinned reference and differential workflow are documented in
[AGENTS.md](AGENTS.md). Measure the affected suite before and after a change
with the same runner and configuration. Use `scripts/phpt_suites.py` to record
fresh corpus results.

- **PHPT runner.** Extend section support where a suite needs it. The runner
  currently skips CGI, PHPDBG and other unsupported execution modes. Bound
  captured output so a noisy child cannot exhaust the runner's memory.
- **Linux builds.** Replace the [test container's link shims](docs/linux-testing.md)
  with supported native libraries before treating a full-featured Linux build
  as a release target.
- **FPM.** Document and measure the differences caused by using threads for
  workers, especially cases that require separate process state.
- **Database drivers.** Match php-src with a real database before claiming
  driver parity. The MySQL drivers use libmysqlclient, whose handshake and
  connection attributes differ from mysqlnd.
- **FFI.** Continue coverage of callbacks, aggregate values passed by value
  and external pointer storage. See [the FFI notes](AGENTS.md#ini-browscap-and-ffi).
- **Performance.** Track the current benchmark commands, measurements and
  optimization work in the [interpreter roadmap](docs/performance-roadmap.md).

See [AGENTS.md](AGENTS.md#known-differential-limits) for known differences to
consider when reviewing the results.
