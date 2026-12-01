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

/// Straight-alpha BGRA for a magnifier on a gradient rounded square, in unit coordinates.
fn pixel(x: f32, y: f32, pixel_size: f32) -> [u8; 4] {
    let coverage = |distance: f32| (0.5 - distance / pixel_size).clamp(0.0, 1.0);

    let (qx, qy) = ((x - 0.5).abs() - 0.25, (y - 0.5).abs() - 0.25);
    let square = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - 0.24;

    let ring = ((x - 0.44).hypot(y - 0.44) - 0.19).abs() - 0.047;
    let along = ((x + y - 2.0 * 0.585) / 2.0).clamp(0.0, 0.165);
    let handle = (x - 0.585 - along).hypot(y - 0.585 - along) - 0.052;
    let mark = coverage(ring.min(handle));

    let t = ((x + y) / 2.0).clamp(0.0, 1.0);
    let channel = |from: f32, to: f32| {
        let background = from + (to - from) * t;
        (background + (255.0 - background) * mark) as u8
    };
    [channel(255.0, 230.0), channel(180.0, 70.0), channel(40.0, 125.0), (coverage(square) * 255.0) as u8]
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
