import { createContext, useContext, type RefObject } from "react";

const MainScrollContext = createContext<RefObject<HTMLElement | null> | null>(
  null
);

export const MainScrollProvider = MainScrollContext.Provider;

export function useMainScrollRef(): RefObject<HTMLElement | null> | null {
  return useContext(MainScrollContext);
}
