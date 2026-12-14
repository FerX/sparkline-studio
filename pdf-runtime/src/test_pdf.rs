//! Small in-memory PDF fixtures, never operator files.
pub fn pdf(objects: Vec<Vec<u8>>) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(obj);
        out.extend_from_slice(b"\nendobj\n");
    }
    let start = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}
pub fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut s = format!("<< /Length {} {dict} >>\nstream\n", data.len()).into_bytes();
    s.extend_from_slice(data);
    s.extend_from_slice(b"\nendstream");
    s
}
pub fn fixture(extra: &str, resources: &str, content: &str, others: Vec<Vec<u8>>) -> Vec<u8> {
    let mut objects=vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 3000 2000.123456789] /Resources << {resources} >> /Contents 4 0 R {extra} >>").into_bytes(),stream("",content.as_bytes())];
    objects.extend(others);
    pdf(objects)
}

pub fn nested_groups() -> Vec<u8> {
    fixture(
        "/CropBox [0 0 600 240]",
        "/XObject << /Outer 5 0 R >>",
        "/Document BMC q /Outer Do Q q 1 0 0 1 300 0 cm /Outer Do Q EMC",
        vec![
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 200 200] /Resources << /XObject << /Inner 6 0 R >> >>",
                b"/Inner Do 0 0 1 rg 70 10 20 20 re f",
            ),
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 200 200] /Resources << /XObject << /Im 7 0 R >> >>",
                b"/Section BMC 1 0 0 rg 10 10 20 20 re f q 2 0 0 1 40 10 cm /Im Do Q EMC",
            ),
            stream(
                "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8",
                &[255, 0, 0, 0, 255, 0],
            ),
        ],
    )
}
