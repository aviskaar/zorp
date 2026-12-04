import { MemoryStore, Note, firstLine } from "./index";
import type { Store } from "./model";
import * as model from "./model";

export function titles(store: Store, ids: string[]): string[] {
  return ids.map((id) => store.get(id)?.title() ?? "");
}

export function seed(): MemoryStore {
  const s = new MemoryStore();
  s.add(new Note("1", "hello\nworld"));
  return s;
}

export const preview = (body: string): string => firstLine(body);

export function first(body: string): string {
  return model.firstLine(body);
}

export function dispatch(table: Record<string, () => void>, name: string): void {
  table[name]();
}
