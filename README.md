# vulkano-spirv

**SPIR-V reflection that generates layout-correct Rust types for your shaders.**

Compile shaders your way (naga/WGSL in `build.rs`, no shaderc required),
then let one macro reflect the SPIR-V into Rust structs whose memory
layout matches the shader's byte for byte.

## Why

Hand-mirroring a WGSL uniform block in Rust is a silent-corruption trap.
WGSL aligns `vec4` members to 16 bytes; a `#[repr(C)]` Rust struct of
`[f32; 4]` arrays packs them at 4 bytes. Every field after that point
lands at the wrong offset, the shader reads shifted garbage, and
*nothing fails* — no compile error, no validation error, just wrong
runtime values. (We shipped exactly this: a missing pad before a `vec4`
biome-UV transform fed the water pass garbage coordinates.)

`vulkano-spirv` eliminates the mirror: structs are generated from the
SPIR-V itself, with explicit padding computed from the `Offset`
decorations and a compile-time `size_of` assert per struct. If a shader
or layout rule ever changes, the build fails loudly instead.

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
fs::write(format!("{out_dir}/water_plane.spv"), bytemuck::cast_slice(&words)).unwrap();
```

Then generate and use the types:

```rust
#[allow(dead_code)]
pub mod generated {
    pub mod water_plane {
        vulkano_spirv::shader!(water_plane);
    }
}
pub use generated::water_plane::WaterPlaneUniforms;

// Construction sites fill the real fields; generated pads take defaults.
let uniforms = WaterPlaneUniforms {
    view_proj,
    glb_to_world: GLB_TO_WORLD_SCALE,
    use_world_y_depth: 1,
    sin_pitch,
    world_to_biome_uv: renderer.world_to_biome_uv(),
    ..Default::default()
};
```

Every struct in the shader becomes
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

## Scope

Reflection only. Compiling shaders and loading/linking the resulting
modules are your `build.rs`'s job (see the `ui` crate's `vulkan.rs` for
helpers that wrap this macro with linked `_binary_<name>_spv` module
loading). Hand-written vertex-input structs remain viable — pipeline
creation already validates those against the shader.
