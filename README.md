# vulkano-spirv

**SPIR-V reflection that generates layout-correct Rust types for your shaders.**

Compile shaders your way (naga/WGSL in `build.rs`, no shaderc required),
then let one macro reflect the SPIR-V into Rust structs whose memory
layout matches the shader's byte for byte.

## Why

Hand-mirroring a WGSL uniform block in Rust is a silent-corruption
trap: WGSL aligns `vec4` members to 16 bytes; a `#[repr(C)]` Rust struct of
`[f32; 4]` arrays packs them at 4 bytes. Every field after that point
lands at the wrong offset, the shader reads shifted garbage, and
*nothing fails* — no compile error, no validation error, just wrong
runtime values.

`vulkano-spirv` eliminates the mirror: structs are generated from the
SPIR-V itself, with explicit padding computed from the `Offset`
decorations and a compile-time `size_of` assert per struct. If a shader
or layout rule ever changes, the build fails loudly instead.

## Why not `vulkano-shaders`?

Upstream's `shader!` macro is a monolith: it compiles GLSL/HLSL/Slang
with `shaderc`/`slangc` binaries from your `PATH` and generates the
loader boilerplate too. Its layout handling is more general than this
crate's — it wraps members in `Padded<T, N>` newtypes, which can
express padding *inside* arrays and matrices (per-element/column
strides) and around external math types (nalgebra/glam) whose layout
Rust won't adjust. Explicit pads between members, as generated here,
cannot express intra-aggregate strides; a uniform array whose stride
exceeds its element size will fail this crate's size assert loudly
rather than miscompile — use upstream for such shaders. Upstream also
has a `bytes:` mode for precompiled SPIR-V, including
`root_path_env: "OUT_DIR"` for build.rs-produced files.

This crate exists for pipelines that don't fit that mold:

- **WGSL-native, in-process build.** Shaders are compiled with naga
  inside `build.rs` — no Vulkan SDK, no `glslc`/`slangc` on `PATH`, no
  C toolchain. `shader!(name)` then reflects `$OUT_DIR/<name>.spv`
  directly; there is no options DSL to learn.
- **Reflection only.** Module loading/linking stays yours (e.g. linked
  `_binary_<name>_spv` symbols, batched or cached shader builds,
  precompiled shader assets) instead of being coupled to the macro's
  loader generation. The whole crate is one small proc-macro.
- **Size asserts.** Every generated struct carries a compile-time
  `size_of` check against the SPIR-V layout, so generator or layout
  drift fails the build rather than corrupting uniforms at runtime.

If you compile GLSL with shaderc and want the batteries included —
or your uniforms use strided arrays/matrices — use upstream
`vulkano-shaders`. If you already own your shader pipeline (naga
WGSL in `build.rs`) and only need layout-exact types from its
SPIR-V for flat uniform blocks, use this.

## Usage

Your `build.rs` compiles shaders with naga and writes `<name>.spv` into
`OUT_DIR` (keep `WriterFlags::DEBUG` so names survive):

```rust
// build.rs
let module = naga::front::wgsl::parse_str(&wgsl_src).unwrap();
let info = naga::valid::Validator::new(
    naga::valid::ValidationFlags::all(),
    naga::valid::Capabilities::all(),
).validate(&module).unwrap();
let words = naga::back::spv::write_vec(&module, &info, &spv_options, None).unwrap();
fs::write(format!("{out_dir}/scene.spv"), bytemuck::cast_slice(&words)).unwrap();
```

Given a shader with

```wgsl
struct Uniforms {
    view_proj: mat4x4<f32>,
    time: f32,
    tint: vec4<f32>,
}
```

generate and use its types:

```rust
#[allow(dead_code)]
pub mod generated {
    pub mod scene {
        vulkano_spirv::shader!(scene);
    }
}
pub use generated::scene::Uniforms;

// Construction sites fill the real fields; generated pads take defaults.
let uniforms = Uniforms {
    view_proj,
    time: elapsed,
    tint: [1.0, 1.0, 1.0, 1.0],
    ..Default::default()
};
```

Note `tint` sits at byte offset 80 in the shader (after `time` at 64) —
the generated struct carries a `_spv_pad` field there so the Rust layout
matches, instead of packing `tint` at offset 68 and shifting it.

Every struct in the shader is generated as
`#[repr(C)] #[derive(Clone, Copy, Default, BufferContents)]`
(plus `Vertex` for a struct literally named `Vertex`). Padding fields
are named `_spv_pad<N>`; structs without `Offset` decorations (vertex
inputs) are emitted unpadded, as before.

## How layout correctness is guaranteed

- Member offsets/sizes are computed from the SPIR-V `Offset`,
  `ArrayStride`, and `MatrixStride` decorations — the same decorations
  the GPU will honour — not from Rust-side assumptions.
- Gaps between consecutive members and tail rounding to the struct
  alignment become explicit `[u8; N]` pad fields.
- Each generated struct carries
  `const _: () = assert!(std::mem::size_of::<T>() == <spv size>);`,
  so any drift between generator, shader, and Rust layout breaks the
  build instead of corrupting uniforms at runtime.
- Types map structurally: `f32`/`u32`/`f16` scalars (`bool` → `u32`),
  vectors and matrices to fixed-size arrays, named structs by
  reference. Unsupported types panic the expansion with the offending
  instruction — extend `type`/`type_size_align` in `src/lib.rs` when
  new shader types appear.
- Known limit: padding is only inserted *between* struct members.
  Uniform arrays/matrices whose element stride exceeds the element
  size (std140-style layouts) are not representable this way; the
  emitted `size_of` assert fails their build loudly instead of
  generating a wrong layout. Use upstream `vulkano-shaders`
  (its `Padded` wrappers handle per-element strides) for those.

## Scope

Reflection only. Compiling shaders and loading/linking the resulting
modules are your `build.rs`'s job (see the `ui` crate's `vulkan.rs` for
helpers that wrap this macro with linked `_binary_<name>_spv` module
loading). Hand-written vertex-input structs remain viable — pipeline
creation already validates those against the shader.
