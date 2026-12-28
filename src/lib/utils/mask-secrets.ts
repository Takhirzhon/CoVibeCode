/** Well-known credential shapes: Atlassian, Anthropic/OpenAI, GitHub, GitLab, Slack, AWS, Google. */
const SECRET_RE =
  /\b(?:ATATT3x|ATCTT3x|sk-|gh[opusr]_|github_pat_|glpat-|xox[abeoprs]-|AKIA|AIza)[A-Za-z0-9_\-=.]{8,}/g;

/** Hide credentials pasted into a prompt before showing it as a chat title. */
export function maskSecrets(text: string): string {
  return text.replace(SECRET_RE, (secret) => `${secret.slice(0, 4)}•••`);
}
