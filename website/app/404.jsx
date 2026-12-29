import { Link } from "@opentf/afw";

export const metadata = { title: "Page not found" };

export default function NotFound() {
  return (
    <section class="hero">
      <div class="container">
        <h1>Page not found</h1>
        <p class="lead">
          <Link href="/">Go to the home page</Link>
        </p>
      </div>
    </section>
  );
}
