import i18n from "../i18n";

const KB = 1024;
const MB = 1024 * 1024;
const GB = 1024 * 1024 * 1024;

type ByteUnitKey =
  | "common.units.b"
  | "common.units.kb"
  | "common.units.mb"
  | "common.units.gb";

export function formatBytes(
  bytes: number,
  t: (key: ByteUnitKey) => string = (k) => i18n.t(k)
): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return `0 ${t("common.units.b")}`;
  }
  const roundedBytes = Math.round(bytes);
  if (roundedBytes < KB) {
    return `${roundedBytes} ${t("common.units.b")}`;
  }
  const roundedKb = Math.round(bytes / KB);
  if (roundedKb < KB) {
    return `${roundedKb} ${t("common.units.kb")}`;
  }
  const mb = bytes / MB;
  if (Number(mb.toFixed(1)) < KB) {
    return `${mb.toFixed(1)} ${t("common.units.mb")}`;
  }
  return `${(bytes / GB).toFixed(2)} ${t("common.units.gb")}`;
}
