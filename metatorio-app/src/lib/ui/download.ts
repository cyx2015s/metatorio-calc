/** Preserve the exact bytes or UTF-8 text provided by the caller. */
export function downloadFile(data: string | ArrayBuffer, filename: string, type = "application/json") {
  const url = URL.createObjectURL(new Blob([data], { type }));
  try {
    const link = document.createElement("a");
    link.href = url;
    link.download = filename;
    link.click();
  } finally {
    setTimeout(() => URL.revokeObjectURL(url), 10000);
  }
}
