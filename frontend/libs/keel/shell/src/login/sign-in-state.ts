import { Injectable } from '@angular/core';

export interface ProviderArrival {
  code: string | null;
  state: string | null;
  iss: string | null;
  error: string | null;
}

export interface LinkedIdentity {
  name: string;
  label: string | null;
}

@Injectable({ providedIn: 'root' })
export class KeelSignInState {
  private arrival: ProviderArrival | null = null;
  private challenge: string | null = null;
  private linked: LinkedIdentity | null = null;

  leaveArrival(arrival: ProviderArrival): void {
    this.arrival = arrival;
  }

  takeArrival(): ProviderArrival | null {
    const arrival = this.arrival;
    this.arrival = null;
    return arrival;
  }

  leaveChallenge(challenge: string): void {
    this.challenge = challenge;
  }

  takeChallenge(): string | null {
    const challenge = this.challenge;
    this.challenge = null;
    return challenge;
  }

  leaveLinked(linked: LinkedIdentity): void {
    this.linked = linked;
  }

  takeLinked(): LinkedIdentity | null {
    const linked = this.linked;
    this.linked = null;
    return linked;
  }
}
