import { startSession } from "./session.js";

const EXAMPLES = [
  "ls -l /bin | head",
  "primes 20",
  "for i in 3 1 2; do echo $i; done | sort",
  "sleep 1 & jobs; wait; echo done",
  'node -p "process.version"',
  'python3 -c "print(2**100)"',
];

export default function Playground() {
  const screen = $ref();
  const picker = $ref();
  let state = $state("starting");
  let message = $state("Starting…");
  let session = null;
  let gone = false;

  const report = (newState, text) => {
    if (gone) return;
    state = newState;
    message = text;
  };
  const start = async (options) => {
    report("starting", "Starting…");
    try {
      session = await startSession(screen, report, options);
      if (gone) session.stop();
    } catch (e) {
      report("error", e.message);
    }
  };

  onMount(() => {
    start();
  });
  onCleanup(() => {
    gone = true;
    session?.stop();
  });

  const run = (command) => session.type(`${command}\r`);
  const upload = async (event) => {
    const input = event.target;
    try {
      const paths = await session.upload([...input.files]);
      report("ready", `Added ${paths.join(", ")}`);
    } catch (e) {
      report("ready", `Could not add the file: ${e.message}`);
    }
    // So that the same file can be chosen again.
    input.value = "";
  };
  const reset = async () => {
    if (!confirm("Delete your files in the playground and start again?")) return;
    const old = session;
    session = null;
    report("starting", "Starting…");
    await old?.stop();
    await start({ fresh: true });
  };

  return (
    <section class="pg">
      <div class="pg-head">
        <h1>Playground</h1>
        <p class={`pg-status ${state}`} role="status">
          {message}
        </p>
        <input type="file" multiple hidden ref={picker} onchange={upload} />
        <button type="button" class="pg-btn" disabled={state !== "ready"} onclick={() => picker.click()}>
          Add files
        </button>
        <button type="button" class="pg-btn" disabled={state === "starting"} onclick={reset}>
          Reset
        </button>
      </div>
      <div class="pg-try">
        <span>Try:</span>
        {EXAMPLES.map((command) => (
          <button type="button" class="pg-btn" disabled={state !== "ready"} onclick={() => run(command)}>
            {command}
          </button>
        ))}
      </div>
      <div class="pg-term">
        <div class="pg-screen" ref={screen}></div>
      </div>
    </section>
  );
}
