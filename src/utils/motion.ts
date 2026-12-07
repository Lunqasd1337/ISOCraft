export const MOTION_DURATION_MS = {
  modalExit: 140,
  drawerClose: 150,
  menuExit: 100,
  flipReorder: 200,
  themeTransition: 180,
  spin: 750,
} as const;

export function prefersReducedMotion(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}
