import type { SVGProps } from "react";

type IconProps = SVGProps<SVGSVGElement> & { size?: number };

function Icon({ size = 16, children, ...rest }: IconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.5}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden
      {...rest}
    >
      {children}
    </svg>
  );
}

export const RefreshIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M13.2 6.4A5.4 5.4 0 0 0 3.1 5.2M2.8 9.6a5.4 5.4 0 0 0 10.1 1.2" />
    <path d="M13.4 2.6v3.8H9.6M2.6 13.4V9.6h3.8" />
  </Icon>
);

export const CheckIcon = (p: IconProps) => (
  <Icon {...p}>
    <path className="tb-check" d="M3.2 8.4 6.5 11.6 12.8 4.6" />
  </Icon>
);

export const GearIcon = (p: IconProps) => (
  <Icon {...p}>
    {/* A toothed cog, so it doesn't read as a sun (light/dark toggle). */}
    <path d="M12.77 6.2 14.57 6.67V9.33L12.77 9.8 12.65 10.1 13.58 11.7 11.7 13.58 10.1 12.65 9.8 12.77 9.33 14.57H6.67L6.2 12.77 5.9 12.65 4.3 13.58 2.42 11.7 3.35 10.1 3.23 9.8 1.43 9.33V6.67L3.23 6.2 3.35 5.9 2.42 4.3 4.3 2.42 5.9 3.35 6.2 3.23 6.67 1.43H9.33L9.8 3.23 10.1 3.35 11.7 2.42 13.58 4.3 12.65 5.9Z" />
    <circle cx="8" cy="8" r="2" />
  </Icon>
);

export const ChevronIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="m6 3.5 4.5 4.5L6 12.5" />
  </Icon>
);

export const BackIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M10 3.5 5.5 8l4.5 4.5" />
  </Icon>
);

export const ExternalIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M6.5 3.5H4a1.5 1.5 0 0 0-1.5 1.5v7A1.5 1.5 0 0 0 4 13.5h7a1.5 1.5 0 0 0 1.5-1.5V9.5M9.5 2.5h4v4M13.2 2.8 7.5 8.5" />
  </Icon>
);

export const DownloadIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M8 2.5v7.5M4.8 7 8 10.2 11.2 7M2.8 12.8h10.4" />
  </Icon>
);

export const BoltIcon = (p: IconProps) => (
  <Icon {...p} fill="currentColor" stroke="none">
    <path d="M9.2 1.5 3.6 9h3.6l-.6 5.5L12.4 7H8.7l.5-5.5Z" />
  </Icon>
);

export const PersonIcon = (p: IconProps) => (
  <Icon {...p}>
    <circle cx="8" cy="5.6" r="2.6" />
    <path d="M3 13.6c.7-2.4 2.7-3.6 5-3.6s4.3 1.2 5 3.6" />
  </Icon>
);

export const AlertIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M8 2.2 14.2 13H1.8L8 2.2Z" />
    <path d="M8 6.5v3M8 11.4v.1" />
  </Icon>
);

export const CopyIcon = (p: IconProps) => (
  <Icon {...p}>
    <rect x="5.5" y="5.5" width="8" height="8" rx="1.5" />
    <path d="M10.5 5.5V4A1.5 1.5 0 0 0 9 2.5H4A1.5 1.5 0 0 0 2.5 4v5A1.5 1.5 0 0 0 4 10.5h1.5" />
  </Icon>
);

export const ChartIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M2.5 13.5h11M4.5 11V8M8 11V4.5M11.5 11V6.5" />
  </Icon>
);

export const PlusIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M8 3v10M3 8h10" />
  </Icon>
);

export const TrashIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M3 4.5h10M6.5 4.5V3h3v1.5M4.5 4.5l.6 8.5h5.8l.6-8.5" />
  </Icon>
);
