//! Draws the app icon and embeds it with the manifest.

use std::path::PathBuf;

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
        processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security><requestedPrivileges>
      <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
    </requestedPrivileges></security>
  </trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application>
  </compatibility>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // mft_probe runs elevated, so its DLLs may only come from System32, never from beside the exe.
    println!("cargo:rustc-link-arg-examples=/DEPENDENTLOADFLAG:0x800");
    let icon = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("everywhere.ico");
    std::fs::write(&icon, ico(&[16, 20, 24, 32, 48, 64, 256])).unwrap();

    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon_with_id(icon.to_str().unwrap(), "1")
        .set_manifest(MANIFEST)
        .set("ProductName", "Everywhere")
        .set("FileDescription", "Everywhere");
    resource.compile().unwrap();
}

/// Straight-alpha BGRA for a magnifier on a melting square, in unit coordinates.
fn pixel(x: f32, y: f32, pixel_size: f32) -> [u8; 4] {
    let coverage = |distance: f32| (0.5 - distance / pixel_size).clamp(0.0, 1.0);
    // Each layer is the same shape, lower and dripping further: how far down, then each drip.
    let layer = |lower: f32, drips: &[(f32, f32)]| {
        let (qx, qy) = ((x - 0.5).abs() - 0.28, (y - 0.38 - lower).abs() - 0.15);
        let mut shape = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - 0.21;
        for &(at, end) in drips {
            let along = y.clamp(0.5, end);
            let drip = (x - at).hypot(y - along) - 0.075;
            let overlap = (0.1 - (shape - drip).abs()).max(0.0) / 0.1;
            shape = shape.min(drip) - overlap * overlap * 0.025;
        }
        coverage(shape)
    };
    let layers = [
        ([0xb8, 0x28, 0x4f], layer(0.1, &[(0.2, 0.83), (0.53, 0.9)])),
        ([0xff, 0x7a, 0x30], layer(0.05, &[(0.3, 0.78), (0.83, 0.86)])),
        ([0xff, 0xd2, 0x3f], layer(0.0, &[(0.17, 0.66), (0.72, 0.74)])),
    ];
    let ring = ((x - 0.45).hypot(y - 0.36) - 0.17).abs() - 0.05;
    let along = ((x + y - 0.58 - 0.49) / 2.0).clamp(0.0, 0.13);
    let handle = (x - 0.58 - along).hypot(y - 0.49 - along) - 0.055;
    let mark = coverage(ring.min(handle));

    let (mut color, mut alpha) = ([0.0f32; 3], 0.0f32);
    for (flavor, covered) in layers.into_iter().chain([([0x2b, 0x15, 0x0e], mark)]) {
        let kept = alpha * (1.0 - covered);
        alpha = covered + kept;
        if alpha > 0.0 {
            for (channel, over) in color.iter_mut().zip(flavor) {
                *channel = (over as f32 * covered + *channel * kept) / alpha;
            }
        }
    }
    [color[2] as u8, color[1] as u8, color[0] as u8, (alpha * 255.0) as u8]
}

fn ico(sizes: &[u32]) -> Vec<u8> {
    let mut directory = Vec::new();
    directory.extend([0u16, 1, sizes.len() as u16].iter().flat_map(|v| v.to_le_bytes()));
    let mut images = Vec::new();
    let first_image = 6 + 16 * sizes.len();

    for &size in sizes {
        let mask_len = size.div_ceil(32) * 4 * size;
        let len = 40 + size * size * 4 + mask_len;

        let side = if size == 256 { 0 } else { size as u8 };
        directory.extend([side, side, 0, 0, 1, 0, 32, 0]);
        directory.extend(len.to_le_bytes());
        directory.extend(((first_image + images.len()) as u32).to_le_bytes());

        // BITMAPINFOHEADER: the height counts the mask, and rows run bottom-up.
        for value in [40, size, size * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
            images.extend(u32::to_le_bytes(value));
        }
        let step = 1.0 / size as f32;
        for row in (0..size).rev() {
            for column in 0..size {
                images.extend(pixel((column as f32 + 0.5) * step, (row as f32 + 0.5) * step, step));
            }
        }
        images.resize(images.len() + mask_len as usize, 0);
    }
    directory.extend(images);
    directory
}
