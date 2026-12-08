'use strict';

/**
 * Something the wrapper refuses to do or could not do, said in words meant
 * for a person. Its message is printed as it is, without a stack.
 */
class Failure extends Error {
  constructor(message) {
    super(message);
    this.name = 'Failure';
  }
}

module.exports = { Failure };
