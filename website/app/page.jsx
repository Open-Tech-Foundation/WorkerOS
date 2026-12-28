import { Link } from "@opentf/web";

export default function Home() {
  return (
    <>
      <section class="hero">
        <div class="container">
          <div class="hero-copy">
            <h1>
              A small Unix-like OS for <span class="grad">browser workers</span>.
            </h1>
            <p class="lead">
              Designed to run real ARM64 programs, unmodified, inside a web page.
              In development.
            </p>
            <Link href="/docs" class="btn btn-primary">
              Read the design <span class="arrow">→</span>
            </Link>
          </div>
        </div>
      </section>
    </>
  );
}
