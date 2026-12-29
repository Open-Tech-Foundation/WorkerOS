import { defineDocsConfig } from "@opentf/afw-docs/config";

export default defineDocsConfig({
  site: { url: "https://workeros.opentechf.org" },
  docs: {
    title: "WorkerOS",
    homeUrl: "/",
    github: "https://github.com/Open-Tech-Foundation/WorkerOS",
    repoUrl: "https://github.com/Open-Tech-Foundation/WorkerOS",
    search: { provider: "afw" },
    nav: [
      { label: "Docs", href: "/docs" },
      { label: "Playground", href: "/playground" },
    ],
  },
});
