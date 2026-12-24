import { Subscription, type Observable } from 'rxjs';

export interface FlightHandlers<T> {
  answered(value: T, keys: ReadonlySet<string>): void;
  failed(error: unknown, keys: ReadonlySet<string>): void;
}

export interface Flight {
  keys: Set<string>;
  subscription: Subscription;
}

export class HomeFlights {
  private readonly flying = new Set<Flight>();

  holds(key: string): boolean {
    return [...this.flying].some((flight) => flight.keys.has(key));
  }

  start<T>(
    keys: readonly string[],
    source: Observable<T>,
    handlers: FlightHandlers<T>,
  ): Promise<void> {
    this.claim(keys);
    const flight: Flight = { keys: new Set(keys), subscription: new Subscription() };
    this.flying.add(flight);
    return new Promise((resolve) => {
      flight.subscription.add(() => {
        this.flying.delete(flight);
        resolve();
      });
      flight.subscription.add(
        source.subscribe({
          next: (value) => handlers.answered(value, flight.keys),
          error: (error: unknown) => {
            handlers.failed(error, flight.keys);
            flight.subscription.unsubscribe();
          },
          complete: () => flight.subscription.unsubscribe(),
        }),
      );
    });
  }

  stop(): void {
    for (const flight of [...this.flying]) {
      flight.subscription.unsubscribe();
    }
  }

  private claim(keys: readonly string[]): void {
    for (const flight of [...this.flying]) {
      let taken = false;
      for (const key of keys) {
        taken = flight.keys.delete(key) || taken;
      }
      if (taken && flight.keys.size === 0) {
        flight.subscription.unsubscribe();
      }
    }
  }
}
