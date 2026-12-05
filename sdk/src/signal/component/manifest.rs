use crate::signal::wire_v010::MAX_MANIFEST_BYTES;

#[derive(Clone, Copy)]
pub struct ManifestBytes {
    bytes: [u8; MAX_MANIFEST_BYTES],
    len: usize,
}

#[expect(clippy::arithmetic_side_effects, reason = "bounded compile-time manifest encoding")]
impl ManifestBytes {
    pub const fn new(
        name: &str,
        version: &str,
        allowed_hosts: &[&str],
        secrets: &[&str],
        interval: u64,
    ) -> Self {
        let mut out = Self { bytes: [0; MAX_MANIFEST_BYTES], len: 0 };
        out.write(b"{\"name\":");
        out.string(name);
        out.write(b",\"version\":");
        out.string(version);
        out.write(b",\"allowed_hosts\":");
        out.strings(allowed_hosts);
        out.write(b",\"secrets\":");
        out.strings(secrets);
        out.write(b",\"default_interval_secs\":");
        out.number(interval);
        out.write(b"}");
        out
    }

    pub const fn byte_len(&self) -> usize {
        self.len
    }

    pub const fn bytes<const N: usize>(&self) -> [u8; N] {
        assert!(N == self.len, "incorrect signal manifest size");
        let (prefix, _) = self.bytes.split_at(N);
        let mut output = [0; N];
        output.copy_from_slice(prefix);
        output
    }

    const fn write(&mut self, bytes: &[u8]) {
        let end = self.len + bytes.len();
        assert!(end <= MAX_MANIFEST_BYTES, "signal manifest exceeds 8 KiB");
        self.bytes.split_at_mut(self.len).1.split_at_mut(bytes.len()).0.copy_from_slice(bytes);
        self.len = end;
    }

    const fn strings(&mut self, values: &[&str]) {
        self.write(b"[");
        let mut index = 0;
        while index < values.len() {
            if index != 0 {
                self.write(b",");
            }
            self.string(values[index]);
            index += 1;
        }
        self.write(b"]");
    }

    const fn string(&mut self, value: &str) {
        let bytes = value.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            let byte = bytes[index];
            assert!(
                byte >= b'!' && byte <= b'~' && byte != b'"' && byte != b'\\',
                "signal manifest fields use printable ASCII without quotes or backslashes"
            );
            index += 1;
        }
        self.write(b"\"");
        self.write(bytes);
        self.write(b"\"");
    }

    const fn number(&mut self, value: u64) {
        if value >= 10 {
            self.number(value / 10);
        }
        self.write(&[b'0' + value.rem_euclid(10).to_le_bytes()[0]]);
    }
}
