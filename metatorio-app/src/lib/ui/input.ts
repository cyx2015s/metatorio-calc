// Number inputs can report a valid zero after underflow. Only inspect the
// significand, since a true zero may have an arbitrary nonzero exponent.
export function underflowed(field: HTMLInputElement, value = field.valueAsNumber) {
  return value === 0 && /[1-9]/.test(field.value.split(/[eE]/, 1)[0]);
}

/** A snapshot can arrive after the user refocused and typed a new draft.
 * Keep it visible through native change, then reconcile on blur. The
 * original focus guard still decides whether the write can be accepted. */
export function publishedValue(input: HTMLInputElement, initial: string | number | null) {
  let typing = false;
  let deferred: string | undefined;
  function update(value: typeof initial) {
    const text = String(value ?? "");
    if (typing) deferred = text;
    else if (input.value !== text) input.value = text;
  }
  function edit() { typing = input.ownerDocument.activeElement === input; }
  function blur() {
    typing = false;
    if (deferred !== undefined) input.value = deferred;
    deferred = undefined;
  }
  update(initial);
  input.addEventListener("input", edit);
  input.addEventListener("blur", blur);
  return { update, destroy() {
    input.removeEventListener("input", edit);
    input.removeEventListener("blur", blur);
  } };
}

// Preserve the original tokens, including a BOM, for Rust. File.text()
// silently replaces malformed input. A JSON round trip would also lose
// duplicate keys and underflowed numbers.
export function decodeExtension(bytes: ArrayBuffer): string {
  try {
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    throw new Error("文件不是有效的 UTF-8 文本，请检查编码");
  }
}
