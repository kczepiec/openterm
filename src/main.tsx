import "./migrateStorage";
import ReactDOM from "react-dom/client";
import "@xterm/xterm/css/xterm.css";
import "./styles.css";
import App from "./App";
import { installTooltips } from "./tooltips";

async function start() {
  if (import.meta.env.DEV && !("__TAURI_INTERNALS__" in window)) {
    (await import("./devMock")).installDevMock();
  }
  installTooltips();
  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(<App />);
}
start();
