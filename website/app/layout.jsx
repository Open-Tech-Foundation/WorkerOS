import { Navbar } from "@opentf/afw-docs";
import config from "../afw.config.js";

export const metadata = {
  titleTemplate: "%s | WorkerOS",
  description: "A small Unix-like OS for browser workers. Runs real ARM64 programs, unmodified, inside a web page.",
  openGraph: { siteName: "WorkerOS", type: "website" },
};

export default function RootLayout(props) {
  return (
    <div class="app">
      <Navbar config={config.docs} />

      <main class="main">{props.children}</main>

      <footer class="footer">
        <div class="container footer-inner">
          <a href="https://opentechf.org" target="_blank" rel="noreferrer">
            Open Tech Foundation
          </a>
          <span>
            Built with{" "}
            <a href="https://afw.opentechf.org/" target="_blank" rel="noreferrer">
              AFW
            </a>
          </span>
        </div>
      </footer>
    </div>
  );
}
