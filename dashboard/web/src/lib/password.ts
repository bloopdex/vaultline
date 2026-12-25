// The server's password rules (ADR-015 §2), checked early for a helpful message.
// The server checks them again, plus its list of common passwords.

export function passwordProblem(password: string, username: string): string | null {
  if (password.length < 12) return "Use at least 12 characters.";
  if (password.length > 256) return "Use at most 256 characters.";
  if (username && password.toLowerCase() === username.toLowerCase()) return "The password cannot be your username.";
  return null;
}
