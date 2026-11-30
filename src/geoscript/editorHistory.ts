import { history } from '@codemirror/commands';
import { Compartment, type Extension, type TransactionSpec } from '@codemirror/state';

/** Undo history that can be emptied after the doc is swapped to a different logical source. */
export const buildResettableHistory = (): { extension: Extension; resetSpecs: () => TransactionSpec[] } => {
  const compartment = new Compartment();
  return {
    extension: compartment.of(history()),
    // A state field keeps its value across a reconfigure it survives, so the history
    // extension has to leave the config and come back to start empty.
    resetSpecs: () => [
      { effects: compartment.reconfigure([]) },
      { effects: compartment.reconfigure(history()) },
    ],
  };
};
