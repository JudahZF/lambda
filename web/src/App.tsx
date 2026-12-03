import * as React from "react";
import { NameBar, SoftKeyBar } from "@/components/console/BottomBars";
import { ActiveOverlays } from "@/components/console/Overlays";
import { SystemBanners, TopBar } from "@/components/console/TopBar";
import { lambdaStore, useScreen, useShowState } from "@/engine/store";
import { MixerScreen } from "@/screens/MixerScreen";
import { StripScreen } from "@/screens/StripScreen";

// Secondary screens are code-split AND prefetched during browser idle after first paint
const loadMeters = () => import("@/screens/MetersScreen");
const loadPatch = () => import("@/screens/PatchScreen");
const loadScenes = () => import("@/screens/ScenesScreen");
const loadRecorder = () => import("@/screens/RecorderScreen");
const loadSetup = () => import("@/screens/SetupScreen");
const loadNetConnect = () => import("@/screens/NetworkConnectScreens");

const MetersScreen = React.lazy(loadMeters);
const PatchScreen = React.lazy(loadPatch);
const ScenesScreen = React.lazy(loadScenes);
const RecorderScreen = React.lazy(loadRecorder);
const SetupScreen = React.lazy(loadSetup);
const NetworkScreen = React.lazy(() => loadNetConnect().then((m) => ({ default: m.NetworkScreen })));
const ConnectScreen = React.lazy(() => loadNetConnect().then((m) => ({ default: m.ConnectScreen })));

export function App() {
  const screen = useScreen();
  const pendingScale = useShowState((s) => s.pendingScaleRevert);
  const screenLocked = useShowState((s) => s.screenLocked);
  const contentRef = React.useRef<HTMLDivElement>(null);
  const shellRef = React.useRef<HTMLDivElement>(null);

  // Enforce DOM inertness and blur any focused console control (e.g. fader slider) when locked
  React.useEffect(() => {
    const el = shellRef.current as (HTMLDivElement & { inert?: boolean }) | null;
    if (el) {
      el.inert = screenLocked;
      if (screenLocked) el.setAttribute("inert", "");
      else el.removeAttribute("inert");
    }
    if (screenLocked && document.activeElement instanceof HTMLElement) {
      document.activeElement.blur();
    }
  }, [screenLocked]);
  const [dims, setDims] = React.useState(() => ({
    w: typeof window !== "undefined" ? window.innerWidth : 1920,
    h: typeof window !== "undefined" ? window.innerHeight : 1080,
    contentH: 868,
  }));

  // Prefetch all secondary chunks once browser is idle so a live show never stalls on Wi-Fi
  React.useEffect(() => {
    const prefetch = () => {
      void loadMeters();
      void loadPatch();
      void loadScenes();
      void loadRecorder();
      void loadSetup();
      void loadNetConnect();
    };
    const win = window as Window & {
      requestIdleCallback?: (cb: () => void) => number;
      cancelIdleCallback?: (id: number) => void;
    };
    if (win.requestIdleCallback) {
      const id = win.requestIdleCallback(prefetch);
      return () => win.cancelIdleCallback?.(id);
    }
    const t = globalThis.setTimeout(prefetch, 600);
    return () => globalThis.clearTimeout(t);
  }, []);

  // Track window and content dimensions via ResizeObserver (never inside rAF)
  React.useEffect(() => {
    const update = () => {
      setDims({
        w: window.innerWidth,
        h: window.innerHeight,
        contentH: contentRef.current?.clientHeight ?? window.innerHeight - 212,
      });
    };
    update();
    const ro = new ResizeObserver(update);
    if (contentRef.current) ro.observe(contentRef.current);
    window.addEventListener("resize", update);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", update);
    };
  }, []);

  // Support URL hash navigation (`#strip`, `#meters`, `#patch`, `#scenes`, `#setup`, `#recorder`)
  React.useEffect(() => {
    const applyHash = () => {
      const h = window.location.hash.replace("#", "");
      const valid = ["mixer", "strip", "meters", "patch", "scenes", "recorder", "setup", "network", "connect"] as const;
      if ((valid as readonly string[]).includes(h)) {
        lambdaStore.setScreen(h as (typeof valid)[number]);
      }
    };
    applyHash();
    window.addEventListener("hashchange", applyHash);
    return () => window.removeEventListener("hashchange", applyHash);
  }, []);

  // Centralized keyboard & Esc hierarchy (contract ui-design.md §3.3 & §8)
  React.useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      // Block all console shortcuts while the surface is locked
      if (lambdaStore.getState().screenLocked) return;
      if (e.key === "Escape") {
        if (pendingScale) {
          lambdaStore.revertDisplayScale();
          return;
        }
        lambdaStore.closeTopmostOverlay();
        return;
      }
      if (e.repeat) return;
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      const target = e.target as HTMLElement | null;
      if (
        target instanceof HTMLInputElement ||
        target instanceof HTMLTextAreaElement ||
        target instanceof HTMLSelectElement ||
        target?.isContentEditable ||
        target?.getAttribute("role") === "slider"
      ) {
        return;
      }
      if (e.key === "m" || e.key === "M") {
        const sel = lambdaStore.getState().selectedStripId;
        lambdaStore.toggleMute(sel);
      } else if (e.key === "s" || e.key === "S") {
        const sel = lambdaStore.getState().selectedStripId;
        lambdaStore.toggleSolo(sel);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [pendingScale]);

  const showSoftKeys = dims.h >= 900;

  return (
    <div className="h-screen w-screen overflow-hidden flex flex-col bg-base text-ink">
      <div ref={shellRef} className="flex-1 min-h-0 flex flex-col overflow-hidden">
        <TopBar />
        <SystemBanners />

        <main ref={contentRef} className="flex-1 min-h-0 flex flex-col overflow-hidden">
          {screen === "mixer" && <MixerScreen containerWidth={dims.w} />}
          {screen === "strip" && (
            <StripScreen containerWidth={dims.w} contentHeight={dims.contentH} />
          )}
          <React.Suspense
            fallback={
              <div className="flex-1 flex items-center justify-center text-ink-dim">Loading…</div>
            }
          >
            {screen === "meters" && <MetersScreen />}
            {screen === "patch" && <PatchScreen />}
            {screen === "scenes" && <ScenesScreen />}
            {screen === "recorder" && <RecorderScreen />}
            {screen === "setup" && <SetupScreen windowWidth={dims.w} />}
            {screen === "network" && <NetworkScreen />}
            {screen === "connect" && <ConnectScreen />}
          </React.Suspense>
        </main>

        {/* Soft Key Bar sits ABOVE the Name Bar (contract ui-design.md §3.2) */}
        {showSoftKeys && <SoftKeyBar />}
        <NameBar containerWidth={dims.w} />
      </div>

      <ActiveOverlays windowWidth={dims.w} />
    </div>
  );
}
