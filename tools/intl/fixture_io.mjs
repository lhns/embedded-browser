// Fixture line format shared by the generators and the Rust tests (src/intl/mod.rs `fixtures`).
// One record per line, fields separated by a tab. In a field, `\` is `\\`, a tab `\t`, a newline
// `\n`, a carriage return `\r`; everything else (non-ASCII too) is raw UTF-8. Lines starting with
// `#` and empty lines are ignored.
export const esc = (s) =>
  String(s).replace(/\\/g, "\\\\").replace(/\t/g, "\\t").replace(/\n/g, "\\n").replace(/\r/g, "\\r");
export const row = (fields) => fields.map(esc).join("\t");
export const fileText = (header, rows) => `# ${header}\n` + rows.map(row).join("\n") + "\n";
