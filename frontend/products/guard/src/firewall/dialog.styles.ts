export const DIALOG_STYLES = `
  :host {
    display: block;
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .text {
    margin: 0;
    font: var(--phx-text-14);
    overflow-wrap: anywhere;
  }
  .text_muted {
    color: var(--phx-ink-muted);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
  }
  @media (max-width: 640px) {
    .actions button {
      flex: 1 1 100%;
    }
  }
`;
