# D-0020: Read the Cycles Principled closure tables from one buffer

- Date: 2026-12-17
- Status: accepted

## Decision

The CPU closure model and the GPU shader read the same Cycles 5.3.0 lookup
tables from one contiguous float storage buffer. The table values come from the
Blender 5.3 Cycles source (`intern/cycles/kernel/tables.h` and the generated
tables in `kernel/tables/`), which the repository treats as Apache-2.0 with its
notices, matching D-0002. The generator is recorded in the table comments. The
shader reads bare `f32` values at fixed offsets built by
`tandoor_core::closure::closure_table_values`; the Rust and WGSL constants must
agree and a GPU test checks both the values and the offsets.

## Buffer layout

Each table is a row-major array of `f32` values with no padding between
tables. Offsets are in floats:

| Table | Offset | Length |
| --- | ---: | ---: |
| GGX directional reflectance E | 0 | 1024 |
| GGX average reflectance E_avg | 1024 | 32 |
| Dielectric Generalized-Schlick interpolation | 1056 | 32768 |
| Fixed-exponent Generalized-Schlick planes | 33824 | 2048 |
| Closed-glass directional reflectance E | 35872 | 32768 |
| Closed-glass average reflectance E_avg | 68640 | 1024 |
| Closed-glass backface inverse directional reflectance | 69664 | 32768 |
| Closed-glass backface inverse average reflectance | 102432 | 1024 |
| Sheen LTC transforms and albedo | 103456 | 3072 |
| Normalized thin-film Fourier sensitivity | 106528 | 3072 |
| CIE 1931 colour-matching rows (D65 dispersion) | 109600 | 243 |
| D65 spectral power distribution | 109843 | 81 |
| **Total** | | **109924** |

The buffer is 439,696 bytes. Before the general closure tables it held 35,872
floats (143,488 bytes); the general closure adds 296,208 bytes. The thin-film
table is normalized at runtime from the Cycles colour-matching table using the
Cycles OCIO D65 XYZ-to-Rec.709 matrix and the first row as the normalizer. The
CIE and D65 tables are read directly by the RGB dispersion path and the
wavelength-to-RGB conversion, matching the Cycles 5.3 `kernel/tables.h` and
`kernel/util/colorspace.h` definitions.

## Material record

The GPU material record also carries the new Principled factors and eight extra
texture slots. The slots share the two existing texture-role arrays: the base
colour role carries the sRGB colour maps, and the metallic-roughness role
carries the linear data maps. Each slot records its layer, bucket, packed wrap,
transform, scale and rectangle size in three four-component vectors. The record
grows from 176 to 720 bytes per material; the material layout test checks every
field offset against the shader declaration.
