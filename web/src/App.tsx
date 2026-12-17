import { meterBus } from "@/engine/meterBus";
import * as React from "react";
import { NameBar, SoftKeyBar } from "@/components/console/BottomBars";
import { ActiveOverlays } from "@/components/console/Overlays";
import { SystemBanners, TopBar } from "@/components/console/TopBar";
import { lambdaStore, useScreen, useShowState } from "@/engine/store";
import { scaleFits } from "@/lib/tokens";
import { MixerScreen } from "@/screens/MixerScreen";
import { StripScreen } from "@/screens/StripScreen";
import MetersScreen from "@/screens/MetersScreen";
import PatchScreen from "@/screens/PatchScreen";
import RecorderScreen from "@/screens/RecorderScreen";
import ScenesScreen from "@/screens/ScenesScreen";
import SetupScreen from "@/screens/SetupScreen";
import { ConnectScreen, NetworkScreen } from "@/screens/NetworkConnectScreens";

export function DemoApp({ onExit }: { onExit: () => void }) {
  React.useEffect(() => {
    lambdaStore.startDemoMeters();
    return () => {
      meterBus.stopDemoSimulation();
      meterBus.reset();
    };
  }, []);
  const screen = useScreen();
  const scale = useShowState((s) => s.displayScale);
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
    if (screenLocked && document.activeElement instanceof HTMLElement && el?.contains(document.activeElement)) {
      document.activeElement.blur();
    }
  }, [screenLocked]);
  const [dims, setDims] = React.useState(() => ({
    w: typeof window !== "undefined" ? window.innerWidth : 1920,
    h: typeof window !== "undefined" ? window.innerHeight : 1080,
    contentH: 868,
  }));

  React.useLayoutEffect(() => {
    lambdaStore.restoreDisplayScale();
  }, []);

  React.useLayoutEffect(() => {
    if (!scaleFits(scale, dims.w)) {
      lambdaStore.revertDisplayScale();
      return;
    }
    const root = document.documentElement;
    root.style.setProperty("--ui-scale", String(scale));
    return () => { root.style.removeProperty("--ui-scale"); };
  }, [scale, dims.w]);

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
      const { screenLocked, overlay, touchKeyboardTarget, pendingScaleRevert } = lambdaStore.getState();
      if (screenLocked || e.defaultPrevented) return;
      if (e.key === "Escape") {
        e.preventDefault();
        if (pendingScaleRevert && overlay.kind === "none" && !touchKeyboardTarget) {
          lambdaStore.revertDisplayScale();
          return;
        }
        lambdaStore.closeTopmostOverlay();
        return;
      }
      if (overlay.kind !== "none" || touchKeyboardTarget || e.repeat) return;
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
  }, []);

  const showSoftKeys = dims.h / scale >= 900;

  return (
    <div className="h-screen w-screen overflow-hidden flex flex-col bg-base text-ink">
      <button className="h-10 bg-warn text-base font-semibold" onClick={onExit}>
        DEMO · Simulated audio and controls · Leave demo
      </button>
      <div ref={shellRef} className="flex-1 min-h-0 flex flex-col overflow-hidden">
        <TopBar />
        <SystemBanners />

        <main ref={contentRef} className="flex-1 min-h-0 flex flex-col overflow-hidden">
          {screen === "mixer" && <MixerScreen containerWidth={dims.w} />}
          {screen === "strip" && (
            <StripScreen containerWidth={dims.w / scale} contentHeight={dims.contentH / scale} />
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
            {screen === "connect" && <ConnectScreen onExit={onExit} />}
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
