// Compatibility entry: the implementation moved to `core/session.js` so the
// Safari package can share it. Re-exported here for existing imports and tests.
export {
  Phase,
  canSend,
  disabledReasons,
  initialState,
  nextSequence,
  reduce,
} from "./core/session.js";
