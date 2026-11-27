// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;

import {ContentRegistry} from "../src/ContentRegistry.sol";
import {DisputeManager} from "../src/DisputeManager.sol";
import {DistributionEscrow} from "../src/DistributionEscrow.sol";
import {GrowlPayments} from "../src/GrowlPayments.sol";
import {LicenseManager} from "../src/LicenseManager.sol";

interface Vm {
    function envAddress(string calldata key) external view returns (address);
    function envUint(string calldata key) external view returns (uint256);
    function startBroadcast(uint256 privateKey) external;
    function stopBroadcast() external;
}

contract Deploy {
    Vm private constant vm = Vm(address(uint160(uint256(keccak256("hevm cheat code")))));

    function run() external returns (
        ContentRegistry registry,
        LicenseManager licenses,
        DistributionEscrow escrow,
        GrowlPayments payments,
        DisputeManager disputes
    ) {
        uint256 deployerKey = vm.envUint("DEPLOYER_PRIVATE_KEY");
        address usdc = vm.envAddress("USDC_ADDRESS");
        address verifier = vm.envAddress("TRANSFER_VERIFIER_ADDRESS");
        address arbitrator = vm.envAddress("ARBITRATOR_ADDRESS");
        vm.startBroadcast(deployerKey);
        registry = new ContentRegistry();
        licenses = new LicenseManager();
        escrow = new DistributionEscrow(usdc, 3 days);
        payments = new GrowlPayments(usdc, address(registry), address(licenses), address(escrow), verifier);
        disputes = new DisputeManager(address(payments), address(escrow), address(licenses), arbitrator, 7 days);
        licenses.setPurchaseManager(address(payments));
        licenses.setDisputeManager(address(disputes));
        escrow.setPurchaseManager(address(payments));
        escrow.setDisputeManager(address(disputes));
        vm.stopBroadcast();
    }
}
