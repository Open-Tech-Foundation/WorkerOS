import { defineRoute } from "@opentf/afw";

// Every page is built once, at build time.
export default defineRoute({ render: "static" });
