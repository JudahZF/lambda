import * as React from "react";
import { createRoot } from "react-dom/client";
import { Console, startup } from "@/screens/Console";
import { Session } from "@/engine/session";
import init from "@/wasm/console";
import "@/index.css";

const rootEl = document.getElementById("root");
if (rootEl) {
  const root = createRoot(rootEl);
  root.render(<p>Starting Lambda…</p>);
  init().then(async () => {
    const session = new Session();
    const target = await startup(session);
    root.render(<React.StrictMode><Console session={session} target={target} /></React.StrictMode>);
  }).catch(error => root.render(<p role="alert">Console unavailable · {String(error)}</p>));
}
