import { useEffect } from "react";
import { lambdaStore, useShowState } from "@/engine/store";
import { computeMixerLayout } from "@/lib/tokens";

/** The channel bank and its name tiles always use the same page, including after a resize. */
export function useMixerBank(containerWidth: number) {
  const layers = useShowState((s) => s.layers);
  const activeLayerIndex = useShowState((s) => s.activeLayerIndex);
  const layerSize = useShowState((s) => s.layerSize);
  const requestedPage = useShowState((s) => s.page);
  const activeDcaSpillId = useShowState((s) => s.activeDcaSpillId);
  const dcas = useShowState((s) => s.dcas);
  const scale = useShowState((s) => s.displayScale);
  const { columnsPerPage } = computeMixerLayout({
    availableWidth: containerWidth / scale,
    layerSize,
    pinnedCount: 2,
  });
  const members = activeDcaSpillId
    ? dcas.find((dca) => dca.id === activeDcaSpillId)?.memberIds
    : layers[activeLayerIndex]?.stripIds;
  // Keep empty spill positions on the last page, without adding an all-empty page.
  const count = activeDcaSpillId
    ? Math.max(1, Math.ceil((members?.length ?? 0) / columnsPerPage)) * columnsPerPage
    : layerSize;
  const totalPages = Math.ceil(count / columnsPerPage);
  const page = Math.min(requestedPage, totalPages - 1);
  useEffect(() => {
    if (requestedPage !== page && lambdaStore.getState().page === requestedPage) {
      lambdaStore.setPage(page);
    }
  }, [page, requestedPage]);
  const start = page * columnsPerPage;
  const end = Math.min(start + columnsPerPage, count);
  const visibleIds = Array.from({ length: end - start }, (_, i) => members?.[start + i] ?? null);
  return { layers, activeLayerIndex, layerSize, activeDcaSpillId, count, totalPages, page, start, end, visibleIds };
}
