# Third-party notices

Some source files in this repository derive from other projects: they port
formulas, control flow or table values. This page names each file, its source
and the notice that the source carries. The files were rewritten in Rust, WGSL
or Python and changed on the way.

## Blender Cycles 5.3

Source: Blender Cycles 5.3.0, `intern/cycles` in the Blender repository. Cycles
states Apache-2.0 as its default licence and marks the files that carry another
one. Its kernel sources and licence files ship inside the Blender 5.3 Python
module, under `scripts/addons_core/cycles`.

The Apache-2.0 text is in [LICENSE-APACHE](LICENSE-APACHE). Cycles distributes
no NOTICE file.

| File here | What it derives from in Cycles | Notice there |
| --- | --- | --- |
| `crates/core/src/closure_tables.rs` | `scene/shader.tables` (GGX, glass and sheen tables), the thin-film table of the shader manager, and the CIE and D65 tables of `kernel/tables.h` | Apache-2.0, Blender Foundation |
| `crates/core/src/closure/mod.rs`, `principled.rs` | `kernel/svm/closure.h`, `kernel/closure/bsdf.h`, `kernel/integrator/surface_shader.h`, `kernel/util/lookup_table.h` | Apache-2.0, 2011-2022 Blender Foundation |
| | `kernel/closure/bsdf_transparent.h`, `emissive.h` | BSD-3-Clause, notice A |
| `crates/core/src/closure/fresnel.rs` | `kernel/closure/bsdf_util.h`, `bsdf_microfacet.h` | BSD-3-Clause, notice A |
| | `kernel/util/colorspace.h`, `kernel/integrator/path_state.h` | Apache-2.0, 2011-2022 Blender Foundation |
| `crates/core/src/closure/lobes.rs` | `kernel/closure/bsdf_microfacet.h`, `bsdf_diffuse.h` | BSD-3-Clause, notice A |
| | `kernel/closure/bsdf_oren_nayar.h`, `bsdf_sheen.h`, `bssrdf.h` | Apache-2.0, 2011-2022 Blender Foundation |
| `crates/core/src/closure/math.rs` | `kernel/sample/mapping.h`, `kernel/closure/bsdf_util.h` | BSD-3-Clause, notice A |
| | `util/math_float3.h`, `util/math_base.h` | Apache-2.0, 2011-2022 Blender Foundation; `math_float3.h` also 2011-2013 Intel Corporation |
| `crates/core/src/closure/subsurface.rs` | `kernel/integrator/subsurface.h`, `subsurface_random_walk.h`, `subsurface_disk.h`, `kernel/closure/bssrdf.h`, `volume.h`, `volume_util.h`, `volume_henyey_greenstein.h` | Apache-2.0, 2011-2024 Blender Foundation |
| `crates/core/src/closure/tests.rs` | The same closure headers, restated as test oracles | As above |
| `crates/core/src/light_tree.rs` | `scene/light_tree.cpp`, `kernel/light/tree.h`, `util/math_base.h` | Apache-2.0, 2011-2022 Blender Foundation |
| `crates/core/src/light.rs` | `kernel/light/point.h`, `spot.h`, `area.h`, `kernel/film/light_passes.h`, `util/math_base.h` | Apache-2.0, 2011-2022 Blender Foundation |
| | `kernel/sample/mapping.h`, `kernel/sample/mis.h` | BSD-3-Clause, notice A |
| `crates/core/src/path_rng.rs` | `kernel/sample/pattern.h`, `sobol_burley.h`, `util.h`, `kernel/tables.h` (Sobol-Burley vectors), `kernel/integrator/init_from_bake.h`, `util/hash.h`, `util/math_base.h` | Apache-2.0, 2011-2022 Blender Foundation |
| `crates/core/src/differential.rs` | `kernel/util/differential.h`, `util/math_float3.h` | Apache-2.0, 2011-2022 Blender Foundation; `math_float3.h` also 2011-2013 Intel Corporation |
| `crates/core/src/texture.rs` | `kernel/util/image_2d.h` (mip level selection) | Apache-2.0, 2011-2026 Blender Foundation |
| `crates/gpu/src/trace.wgsl` | Every source above, and `kernel/integrator/shade_surface.h`, `kernel/light/sample.h`, `kernel/bvh/util.h`, `kernel/geom/triangle_intersect.h`, `util/math_intersect.h` | As above; the five added files are Apache-2.0, 2011-2022 Blender Foundation (`triangle_intersect.h`: 2014-2022) |
| `crates/gpu/tests/estimator.rs`, `textures.rs` | `kernel/light/sample.h`, `kernel/light/tree.h`, `kernel/bvh/util.h`, `kernel/geom/triangle_intersect.h`, `util/math_intersect.h`, restated as test oracles | Apache-2.0, 2011-2022 Blender Foundation (`triangle_intersect.h`: 2014-2022) |
| | `kernel/closure/bsdf_util.h`, `bsdf_microfacet.h`, restated as test oracles | BSD-3-Clause, notice A |
| `scripts/closed_box_reference.py` | `scene/shader.tables` rows, `kernel/closure/bsdf_util.h`, `bsdf_microfacet.h`, `kernel/util/lookup_table.h` | As above |

### Notice A

Files marked "BSD-3-Clause, notice A" carry these lines:

```text
SPDX-FileCopyrightText: 2009-2010 Sony Pictures Imageworks Inc., et al. All Rights Reserved.
SPDX-FileCopyrightText: 2011-2022 Blender Foundation
SPDX-License-Identifier: BSD-3-Clause

Adapted code from Open Shading Language.
```

Cycles distributes this licence text for them:

```text
BSD 3-Clause License

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
   contributors may be used to endorse or promote products derived from
   this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## LLVM libc++

`libcxx_nth_element` in `crates/core/src/light_tree.rs` follows the algorithm of
`std::nth_element` in libc++, so that a tie in the light tree falls as it does
in Blender. The LLVM Project states Apache-2.0 with the LLVM exceptions:

```text
---- LLVM Exceptions to the Apache 2.0 License ----

As an exception, if, as a result of your compiling your source code, portions
of this Software are embedded into an Object form of such source code, you
may redistribute such embedded portions in such Object form without complying
with the conditions of Sections 4(a), 4(b) and 4(d) of the License.

In addition, if you combine or link compiled forms of this Software with
software that is licensed under the GPLv2 ("Combined Software") and if a
court of competent jurisdiction determines that the patent provision (Section
3), the indemnity provision (Section 9) or other Section of the License
conflicts with the conditions of the GPLv2, you may retroactively and
prospectively choose to deem waived or otherwise exclude such Section(s) of
the License, but only in their entirety and only with respect to the Combined
Software.
```
