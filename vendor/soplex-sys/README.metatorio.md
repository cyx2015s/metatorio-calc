# Local SoPlex sys patch

This is a vendored copy of `soplex-sys 0.1.6` (Apache-2.0), based on
`mmghannam/soplex-sys` at commit `49cf3605257d3f567ed2774f168ce5c5fd640a10`. The workspace patches crates.io through the root
`[patch.crates-io]` entry.

Changes in `build.rs`:

- force C++17 and `/EHsc` on MSVC (SoPlex 7.1's CMakeLists pins C++14, but its
  bundled fmt requires C++17 and the C++ runtime needs exception handling);
- define `_SECURE_SCL=0` so the old bundled fmt does not use the removed
  `stdext::checked_array_iterator`;
- build the C++ library in Release even for Rust dev profiles, matching the
  release CRT / iterator-debug settings used by `highs-sys`;
- set the MSVC runtime to match Rust's `crt-static` setting;
- create `soplex.lib` as an alias of SoPlex's actual `libsoplex.lib` output,
  because this crate links `static=soplex`; the alias is always overwritten so
  an older non-Boost build cannot survive a rebuild;
- link zlib only on non-Windows targets: Linux/macOS SoPlex finds zlib and
  needs it for `zstr`, while the Windows build has no `z.lib`;
- disable shared libraries and track changes to the C interface and MPS reader header;
- enable Boost.Multiprecision from `vendor/boost` and disable GMP/MPFR/quadmath.

With Boost.Multiprecision active, SoPlex's rational path uses `cpp_rational`.
This is exact rational mode, not the floating-point solver.

## Free-format MPS records

The local change in `soplex/src/soplex/mpsinput.h` raises
`MPSInput::MAX_LINE_LEN` from 256 to 512 bytes. The Rust adapter writes the
exact dyadic value of each finite binary64 coefficient as an integer or a
reduced fraction. The smallest positive subnormal needs the denominator
2^1074, which has 324 decimal digits. Even with a sign, a 16-digit numerator
and two 64-bit indices, a generated record fits in 400 bytes. The existing
free-format reader already preserves long fields. This patch changes only
the buffer capacity and leaves solver tolerances and arithmetic unchanged.

`build.rs` passes the size in `METATORIO_MPS_LINE_BYTES` on the C++ command
line as well. This invalidates older Ninja objects even when the MSVC
dependency scanner missed the header. Every translation unit must agree
on the layout of `MPSInput`.
