export interface BootOptions {
  /**
   * Programs to add to the built-in shell and tools: names of add-ons, such as
   * "node", or URLs of folders made by `workeros image`. Applied in order.
   */
  add?: (string | URL)[];
  /** Folder with the add-ons that `add` names. Default: `add-ons/` in this package. */
  addOns?: string | URL;
  /** Memory for all programs together: "1GiB" (the default), "512MiB", or MiB. */
  memory?: string | number;
  /** The most processes and threads at a time. Default 1000. */
  processes?: number;
  /**
   * Save files in this browser under this name. Without it nothing is kept.
   * `boot` fails with code "EBUSY" if another tab uses the name, and "ENOTSUP" if
   * the browser cannot save files.
   */
  persist?: string;
  /** Report every system call to `onLog`. */
  trace?: boolean;
  /** Receives reports of crashed programs. Default: the console. */
  onLog?: (line: string) => void;
  /** Called when files cannot be saved, for example when storage is full. */
  onSaveError?: (error: Error) => void;
  /** Where to load `workeros.wasm` from. Default: beside this package. */
  wasm?: string | URL;
  /** Folder with the built-in shell and tools. Default: `base/` in this package. */
  base?: string | URL;
}

export interface RunOptions {
  /** Default "/". */
  cwd?: string;
  /** Added to PATH, HOME and LANG. `null` removes one of those. */
  env?: Record<string, string | null | undefined>;
  /** End the program and what it started after this many milliseconds. */
  timeout?: number;
}

export interface Exit {
  /** The exit code; 128 plus the signal if a signal ended the program. */
  code: number;
  signal: number | null;
  reason: "exit" | "signal" | "timeout" | "memory" | "shutdown";
}

export type Signal = "SIGHUP" | "SIGINT" | "SIGQUIT" | "SIGKILL" | "SIGUSR1" | "SIGUSR2" | "SIGTERM" | "SIGCONT" | "SIGSTOP" | number;
export type Data = string | ArrayBuffer | ArrayBufferView;
export type Output = ReadableStream<Uint8Array> & AsyncIterable<Uint8Array>;

interface Running {
  readonly pid: number;
  readonly exited: Promise<Exit>;
  /** Signal the program and what it started. False if it had already ended. */
  kill(signal?: Signal): Promise<boolean>;
  /** Resolves when the program has room for all of it. */
  write(data: Data): Promise<void>;
}

export interface Process extends Running {
  readonly stdin: WritableStream<Data>;
  /** Read or cancel both outputs: a program waits when nobody reads. */
  readonly stdout: Output;
  readonly stderr: Output;
}

export interface TerminalSession extends Running {
  readonly output: Output;
  resize(cols: number, rows: number): Promise<void>;
}

export interface TerminalOptions extends RunOptions {
  /** Default "/bin/sh". */
  command?: string;
  args?: string[];
  cols?: number;
  rows?: number;
}

export interface FileInfo {
  type: "file" | "directory" | "symlink";
  size: number;
  mode: number;
  /** Milliseconds since 1970. */
  mtime: number;
}

export interface FileSystem {
  read(path: string): Promise<Uint8Array>;
  readText(path: string): Promise<string>;
  /** Creates or replaces a file. */
  write(path: string, data: Data, options?: { mode?: number }): Promise<void>;
  stat(path: string): Promise<FileInfo>;
  lstat(path: string): Promise<FileInfo>;
  list(path: string): Promise<(FileInfo & { name: string })[]>;
  /** Creates parents too. An existing directory is not an error. */
  mkdir(path: string): Promise<void>;
  /** Removes a file, or a directory with everything in it. */
  remove(path: string): Promise<void>;
  rename(path: string, to: string): Promise<void>;
  symlink(target: string, path: string): Promise<void>;
  readlink(path: string): Promise<string>;
  chmod(path: string, mode: number): Promise<void>;
}

export interface WorkerOS {
  /** Files. Paths are absolute. */
  readonly fs: FileSystem;
  spawn(command: string, args?: string[], options?: RunOptions): Promise<Process>;
  /** Run a program to its end and return everything it printed, as text. */
  exec(command: string, args?: string[], options?: RunOptions & { input?: Data }): Promise<Exit & { stdout: string; stderr: string }>;
  terminal(options?: TerminalOptions): Promise<TerminalSession>;
  /** Save files now. Without this they are saved within about a second. */
  save(): Promise<void>;
  usage(): Promise<{ memory: number; programs: number; loading: number }>;
  /** Save files and stop everything. */
  shutdown(): Promise<void>;
}

/** How a request to the system failed. `code` is a name such as "ENOENT". */
export class WorkerOSError extends Error {
  code?: string;
}

/** Delete what `persist: name` saved. Shut that system down first. */
export function deleteSaved(name: string): Promise<void>;

export function boot(options?: BootOptions): Promise<WorkerOS>;
