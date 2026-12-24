export interface RefreshTarget {
  run(): Promise<void>;
}

export interface RefreshClock {
  stop(): void;
}

export function startRefresh(
  seconds: number,
  target: RefreshTarget,
  page: Document = document,
): RefreshClock {
  if (seconds <= 0) {
    return { stop: () => undefined };
  }
  let running = false;
  let missed = false;
  const fire = (): void => {
    if (page.hidden) {
      missed = true;
      return;
    }
    if (running) {
      return;
    }
    missed = false;
    running = true;
    void target.run().finally(() => {
      running = false;
    });
  };
  const timer = setInterval(fire, seconds * 1000);
  const shown = (): void => {
    if (!page.hidden && missed) {
      fire();
    }
  };
  page.addEventListener('visibilitychange', shown);
  return {
    stop: () => {
      clearInterval(timer);
      page.removeEventListener('visibilitychange', shown);
    },
  };
}
