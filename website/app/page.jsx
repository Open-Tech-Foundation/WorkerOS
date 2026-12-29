import { Link } from "@opentf/afw";

export const metadata = {
  title: { absolute: "WorkerOS: a Unix-like OS for browser workers" },
};

export default function Home() {
  return (
    <section class="hero">
      <div class="container">
        <h1>
          A small Unix-like OS for <span class="grad">browser workers</span>.
        </h1>
        <p class="lead">Runs real ARM64 programs, unmodified, inside a web page. In development.</p>
        <div class="hero-cta">
          <Link href="/playground" class="btn btn-primary">
            Open the playground <span class="arrow">→</span>
          </Link>
          <Link href="/docs" class="btn">
            Read the docs
          </Link>
        </div>
      </div>
    </section>
  );
}
