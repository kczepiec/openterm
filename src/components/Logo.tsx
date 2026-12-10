/** OpenTerm mark: `>_` prompt in a rounded tile, monochrome — follows the surrounding text colour. */
export default function OpenTermLogo({ size = 22 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 64 64" aria-label="OpenTerm" style={{ color: "var(--text)" }}>
      <rect x="2" y="2" width="60" height="60" rx="15" fill="currentColor" fillOpacity=".1" />
      <polyline points="19,21 30,32 19,43" fill="none" stroke="currentColor" strokeWidth="6" strokeLinecap="round" strokeLinejoin="round" />
      <rect x="33" y="40.5" width="16.5" height="5" rx="2.5" fill="currentColor" fillOpacity=".55" />
    </svg>
  );
}
