import { DocsLayout } from "@opentf/afw-docs";
import config from "../../afw.config.js";

// The navbar and footer come from the root layout.
export default function DocsSection(props) {
  return (
    <DocsLayout config={config.docs} siteUrl={config.site.url} frame={false}>
      {props.children}
    </DocsLayout>
  );
}
