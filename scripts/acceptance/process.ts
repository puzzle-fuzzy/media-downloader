type Output = "pipe" | "inherit" | "ignore" | Bun.BunFile;
type Child = Bun.Subprocess<"ignore" | "inherit", Output, Output>;
type Options<Out extends Output, Err extends Output> = {
  cwd?: string;
  env?: NodeJS.ProcessEnv;
  stdin?: "ignore" | "inherit";
  stdout: Out;
  stderr: Err;
};
type Owned = {
  child: Child;
  cleanup: boolean;
  signal: NodeJS.Signals;
  stopping?: Promise<void>;
  timer?: ReturnType<typeof setTimeout>;
};

function signalGroup(pid: number, signal: NodeJS.Signals | 0) {
  try {
    process.kill(-pid, signal);
    return true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ESRCH") return false;
    // 查询暂不可用也不能当作已退出；继续有界等待，实际终止失败仍报错。
    if (signal === 0 && (error as NodeJS.ErrnoException).code === "EPERM") return true;
    throw error;
  }
}

/** 只管理自己以 setsid 启动的进程组，不搜索或终止系统上的其他进程。 */
export class AcceptanceProcesses {
  private readonly owned = new Map<number, Owned>();
  private closed = false;
  private interrupted = false;
  private readonly onSignal = () => {
    this.interrupted = true;
    for (const entry of this.owned.values()) {
      // 信号不能打断 finally 中已经开始的卸载等必要清理。
      if (!entry.cleanup) void this.stop(entry).catch(() => {});
    }
  };

  constructor(private readonly graceMs = 1_000, private readonly killMs = 1_000) {
    if (process.platform === "win32") throw new Error("隔离验收进程组仅支持 POSIX 系统。");
    process.on("SIGINT", this.onSignal);
    process.on("SIGTERM", this.onSignal);
  }

  get stopped() { return this.interrupted; }

  check() {
    if (this.closed) throw new Error("隔离验收进程管理已结束。");
    if (this.interrupted) throw new Error("验收已中断，正在清理本次进程与挂载。");
  }

  spawn<Out extends Output, Err extends Output>(args: string[], options: Options<Out, Err>, signal: NodeJS.Signals = "SIGTERM") {
    this.check();
    return this.start(args, options, false, signal);
  }

  /** 中断后只允许调用者显式启动必要清理，并为清理命令设置上限。 */
  spawnCleanup<Out extends Output, Err extends Output>(args: string[], options: Options<Out, Err>, timeoutMs = 15_000) {
    if (this.closed) throw new Error("隔离验收进程管理已结束。");
    const child = this.start(args, options, true, "SIGTERM");
    const entry = this.owned.get(child.pid)!;
    entry.timer = setTimeout(() => { void this.stop(entry).catch(() => {}); }, timeoutMs);
    return child;
  }

  private start<Out extends Output, Err extends Output>(args: string[], options: Options<Out, Err>, cleanup: boolean, signal: NodeJS.Signals) {
    const child = Bun.spawn(args, {
      ...options, stdin: options.stdin ?? "ignore", detached: true,
    });
    this.owned.set(child.pid, { child, cleanup, signal });
    return child;
  }

  async wait(child: Child) {
    const entry = this.owned.get(child.pid);
    if (!entry || entry.child !== child) throw new Error("不能等待未登记的验收进程。");
    const code = await child.exited;
    // 直接子进程已经退出时，也要回收留在同组的孙进程。
    await this.stop(entry);
    if (!entry.cleanup) this.check();
    return code;
  }

  private stop(entry: Owned): Promise<void> {
    if (entry.stopping) return entry.stopping;
    entry.stopping = (async () => {
      clearTimeout(entry.timer);
      const pid = entry.child.pid;
      if (signalGroup(pid, entry.signal)) {
        const deadline = Date.now() + this.graceMs;
        while (signalGroup(pid, 0) && Date.now() < deadline) await Bun.sleep(20);
        if (signalGroup(pid, 0)) signalGroup(pid, "SIGKILL");
        const killed = Date.now() + this.killMs;
        while (signalGroup(pid, 0) && Date.now() < killed) await Bun.sleep(20);
        if (signalGroup(pid, 0)) throw new Error(`验收进程组 ${pid} 未能退出，请保留隔离目录检查。`);
      }
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        await Promise.race([
          entry.child.exited,
          new Promise<never>((_, reject) => {
            timer = setTimeout(() => reject(new Error(`无法确认验收进程 ${pid} 已退出。`)), this.killMs);
          }),
        ]);
      } finally { clearTimeout(timer); }
    })();
    return entry.stopping;
  }

  async stopAll() {
    const results = await Promise.allSettled([...this.owned.values()].map((entry) => this.stop(entry)));
    for (const result of results) if (result.status === "rejected") throw result.reason;
  }

  async close() {
    try { await this.stopAll(); }
    finally {
      this.closed = true;
      process.removeListener("SIGINT", this.onSignal);
      process.removeListener("SIGTERM", this.onSignal);
    }
  }
}
