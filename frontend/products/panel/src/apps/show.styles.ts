export const PAIR_STYLES = `
  .pair {
    display: grid;
    grid-template-columns: minmax(0, 1.6fr) minmax(0, 1fr);
    gap: 16px;
    align-items: start;
  }
  .pair.even {
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  }
  .col {
    display: flex;
    flex-direction: column;
    gap: 16px;
    min-width: 0;
  }
  @media (max-width: 900px) {
    .pair,
    .pair.even {
      grid-template-columns: minmax(0, 1fr);
    }
  }
`;

export const FACT_STYLES = `
  .val {
    display: block;
    min-width: 0;
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .sub {
    display: block;
    color: var(--phx-ink-muted);
  }
`;
