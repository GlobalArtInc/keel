import { trustedAddress, type PageAddress } from './address';

export interface SignInPlace {
  elsewhere: string | null;
}

export function placeOf(address: string | null | undefined, page: PageAddress): SignInPlace | null {
  const trusted = address ? trustedAddress(address, page) : null;
  return trusted === null
    ? null
    : { elsewhere: trusted.origin === page.origin ? null : trusted.origin };
}
