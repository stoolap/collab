export type PerformancePeriod = 1 | 7 | 30;

// Use local calendar boundaries; a day can have 23 or 25 hours.
export function performanceRange(period: PerformancePeriod, now = new Date()) {
  const boundary = (offset: number) => new Date(now.getFullYear(), now.getMonth(), now.getDate() + offset).getTime();
  const days = Math.min(period, 7);
  return { period, from: boundary(1 - period), until: boundary(1), days: Array.from({ length: days }, (_, i) => boundary(1 - days + i)) };
}
