import type { Purchase } from "./payments";

const keyFor = (profileId: string) => `growl.demo.purchases.${profileId}`;

export function loadDemoPurchases(profileId: string): Purchase[] {
  try {
    const value = localStorage.getItem(keyFor(profileId));
    if (!value) return [];
    const parsed = JSON.parse(value) as unknown;
    return Array.isArray(parsed) ? parsed as Purchase[] : [];
  } catch {
    return [];
  }
}

export function saveDemoPurchases(profileId: string, purchases: Purchase[]): void {
  try {
    localStorage.setItem(keyFor(profileId), JSON.stringify(purchases.slice(0, 100)));
  } catch {
    // The demo remains usable when browser storage is unavailable.
  }
}
