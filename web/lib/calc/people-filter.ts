export function fuzzy(term: string, text: string) {
  const haystack = text.toLowerCase();
  let index = 0;
  for (const ch of term.toLowerCase().replace(/\s/g, "")) {
    index = haystack.indexOf(ch, index);
    if (index < 0) return false;
    index++;
  }
  return true;
}
