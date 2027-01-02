export function friendlyError(error: unknown) {
  const message = error instanceof Error ? error.message : String(error);
  return message.replace(/^(?:\s*(?:error|configuration error|runtime execution error|backend '[^']*' error):\s*)+/i, "") || message;
}
