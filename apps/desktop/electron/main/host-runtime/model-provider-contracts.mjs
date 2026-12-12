export class ModelCredentialNotFoundError extends Error {
    providerId;
    constructor(providerId) {
        super(`No credential is configured for model provider "${providerId}".`);
        this.name = 'ModelCredentialNotFoundError';
        this.providerId = providerId;
    }
}
export async function resolveOpenAICompatibleProviderConfig(options) {
    const credential = await options.credentials.resolve({
        providerId: options.providerId,
        profileId: options.profileId,
    });
    if (!credential?.apiKey.trim()) {
        throw new ModelCredentialNotFoundError(options.providerId);
    }
    return {
        providerId: options.providerId,
        apiKey: credential.apiKey,
        baseUrl: credential.baseUrl?.trim() || options.defaultBaseUrl || 'https://api.openai.com/v1',
        organizationId: credential.organizationId,
        headers: credential.headers,
    };
}
