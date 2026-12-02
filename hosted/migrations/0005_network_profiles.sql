-- Keep existing devnet rows intact while permitting a separately configured
-- mainnet-beta deployment. Invoice terms bind each row to that network's USDC.
ALTER TABLE public.wallet_challenges
    DROP CONSTRAINT wallet_challenges_network_check,
    ADD CONSTRAINT wallet_challenges_network_check
        CHECK (network IN ('devnet', 'mainnet-beta'));

ALTER TABLE public.receiving_wallets
    DROP CONSTRAINT receiving_wallets_network_check,
    ADD CONSTRAINT receiving_wallets_network_check
        CHECK (network IN ('devnet', 'mainnet-beta'));

ALTER TABLE public.invoices
    DROP CONSTRAINT invoices_network_check,
    DROP CONSTRAINT invoices_mint_check,
    ADD CONSTRAINT invoices_network_mint_check CHECK (
        (network = 'devnet'
            AND mint = '4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU')
        OR
        (network = 'mainnet-beta'
            AND mint = 'EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v')
    ),
    ADD CONSTRAINT invoices_merchant_id_network_key
        UNIQUE (merchant_id, id, network);

ALTER TABLE public.payment_observations
    DROP CONSTRAINT payment_observations_network_check,
    ADD CONSTRAINT payment_observations_network_check
        CHECK (network IN ('devnet', 'mainnet-beta')),
    ADD CONSTRAINT payment_observations_invoice_network_fkey
        FOREIGN KEY (merchant_id, invoice_id, network)
        REFERENCES public.invoices (merchant_id, id, network);
