export function connectorDirection(connector) {
  return connector?.direction || 'both'
}

export function supportsInbound(connector) {
  const direction = connectorDirection(connector)
  return direction === 'inbound' || direction === 'both'
}

export function supportsOutbound(connector) {
  const direction = connectorDirection(connector)
  return direction === 'outbound' || direction === 'both'
}

export function connectorHost(connector) {
  const config = connector?.config || {}
  if (supportsInbound(connector) && config.imap_host) return config.imap_host
  if (supportsOutbound(connector) && config.smtp_host) return config.smtp_host
  return config.imap_host || config.smtp_host || ''
}

export function buildEmailConnectorPayload(direction, values) {
  const inbound = direction === 'inbound'
  const config = inbound
    ? {
        imap_host: values.imapHost.trim(),
        imap_port: Number(values.imapPort) || 993,
        imap_tls: values.imapTls,
        username: values.username.trim(),
        from_address: values.fromAddress.trim() || values.username.trim(),
      }
    : {
        smtp_host: values.smtpHost.trim(),
        smtp_port: Number(values.smtpPort) || 587,
        smtp_tls: values.smtpTls,
        username: values.username.trim(),
        from_address: values.fromAddress.trim(),
      }
  const secrets = inbound
    ? { imap_password: values.imapPassword }
    : { smtp_password: values.smtpPassword }
  return {
    provider: 'email',
    direction,
    display_name: values.displayName || values.fromAddress || values.username,
    config,
    secrets,
  }
}
