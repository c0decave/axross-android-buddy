//! The program's icon as Windows resources: a `.ico` turned into a `.res`
//! file (RT_ICON for each of its images, RT_GROUP_ICON 1 naming them),
//! which MSVC's linker takes as it is - no resource compiler and no crate
//! needed. Used by build.rs (the Windows build) and tests/app_icons.rs.

/// RT_ICON and RT_GROUP_ICON.
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
/// U.S. English, as `rc` writes it.
const LANG: u16 = 0x0409;

fn u16_at(b: &[u8], i: usize) -> Result<u16, String> {
    b.get(i..i + 2)
        .map(|x| u16::from_le_bytes([x[0], x[1]]))
        .ok_or_else(|| format!("the .ico ends at {i}"))
}

fn u32_at(b: &[u8], i: usize) -> Result<u32, String> {
    b.get(i..i + 4)
        .map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
        .ok_or_else(|| format!("the .ico ends at {i}"))
}

/// One resource: its 32-byte header (numbered type and name), its data,
/// padded to four bytes.
fn resource(out: &mut Vec<u8>, ty: u16, name: u16, flags: u16, lang: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&ty.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&name.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&lang.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

/// The `.res` of a `.ico`: its images as icon resources 1..n, group 1.
pub fn ico_to_res(ico: &[u8]) -> Result<Vec<u8>, String> {
    if u16_at(ico, 0)? != 0 || u16_at(ico, 2)? != 1 {
        return Err("not an .ico".into());
    }
    let count = u16_at(ico, 4)?;
    if count == 0 {
        return Err("an .ico without images".into());
    }
    let mut out = Vec::new();
    // (a .res starts with an empty resource of type 0, name 0)
    resource(&mut out, 0, 0, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&count.to_le_bytes());
    for k in 0..count {
        let e = 6 + 16 * k as usize;
        let entry = ico.get(e..e + 16).ok_or("the .ico's directory is cut")?;
        let size = u32_at(ico, e + 8)? as usize;
        let at = u32_at(ico, e + 12)? as usize;
        let data = ico
            .get(at..at + size)
            .ok_or_else(|| format!("image {k} lies outside the .ico"))?;
        let id = k + 1;
        // (MOVEABLE | DISCARDABLE, as rc marks an icon's image)
        resource(&mut out, RT_ICON, id, 0x1010, LANG, data);
        // GRPICONDIRENTRY: the .ico's entry with the image's id for its
        // offset
        group.extend_from_slice(&entry[0..12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    // (MOVEABLE | PURE | DISCARDABLE, as rc marks the group)
    resource(&mut out, RT_GROUP_ICON, 1, 0x1030, LANG, &group);
    Ok(out)
}
