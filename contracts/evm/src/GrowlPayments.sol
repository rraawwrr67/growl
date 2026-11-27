// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;

import {PurchaseManager} from "./PurchaseManager.sol";

/// @notice Backward-compatible deployment name for the existing Growl client.
contract GrowlPayments is PurchaseManager {
    constructor(
        address usdcAddress,
        address registryAddress,
        address licenseManagerAddress,
        address distributionEscrowAddress,
        address transferVerifierAddress
    ) PurchaseManager(
        usdcAddress,
        registryAddress,
        licenseManagerAddress,
        distributionEscrowAddress,
        transferVerifierAddress
    ) {}
}
